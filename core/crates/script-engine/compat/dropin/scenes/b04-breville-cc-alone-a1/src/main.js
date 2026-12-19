// Inside a Breville Barista Express (BES870) — 3D explainer, 1080x1920, 30 fps, 49.2 s.
// Units: centimetres. Origin = counter top, centre of the machine footprint. +x = right, +y = up, +z = toward viewer.
// Everything is driven by update(t) (pure function of time), so any frame can be rendered on demand.
import * as THREE from 'three';
import { RoomEnvironment } from 'three/addons/environments/RoomEnvironment.js';

const W = 1080, H = 1920, DURATION = 49.2;
const PI = Math.PI;
const params = new URLSearchParams(location.search);
const STILL = params.has('still');

// ---------------------------------------------------------------- renderer / scene
const stage = document.getElementById('stage');
const renderer = new THREE.WebGLRenderer({ antialias: true, preserveDrawingBuffer: true });
renderer.setPixelRatio(1);
renderer.setSize(W, H);
renderer.toneMapping = THREE.ACESFilmicToneMapping;
renderer.toneMappingExposure = 1.0;
renderer.shadowMap.enabled = true;
renderer.shadowMap.type = THREE.PCFShadowMap;
renderer.localClippingEnabled = true;
stage.prepend(renderer.domElement);

const scene = new THREE.Scene();
scene.background = new THREE.Color(0x2a2522);
const pmrem = new THREE.PMREMGenerator(renderer);
scene.environment = pmrem.fromScene(new RoomEnvironment(), 0.04).texture;
scene.environmentIntensity = 0.55;

const camera = new THREE.PerspectiveCamera(34, W / H, 1, 2000);

// ---------------------------------------------------------------- helpers
const clamp01 = (x) => Math.min(1, Math.max(0, x));
const smooth = (x) => { x = clamp01(x); return x * x * (3 - 2 * x); };
const ramp = (t, a, b) => smooth((t - a) / (b - a));
const lerp = (a, b, u) => a + (b - a) * u;
// keys: [[t, ...values]] -> eased piecewise interpolation (holds before first / after last key)
function track(t, keys) {
  if (t <= keys[0][0]) return keys[0].slice(1);
  for (let i = 0; i < keys.length - 1; i++) {
    const a = keys[i], b = keys[i + 1];
    if (t <= b[0]) { const u = smooth((t - a[0]) / (b[0] - a[0])); return a.slice(1).map((v, j) => lerp(v, b[j + 1], u)); }
  }
  return keys[keys.length - 1].slice(1);
}
// fade in over [a, a+f], out over [b-f, b]
const window01 = (t, a, b, f = 0.3) => Math.min(ramp(t, a, a + f), 1 - ramp(t, b - f, b));

function canvasTex(w, h, draw, srgb = true) {
  const c = document.createElement('canvas'); c.width = w; c.height = h;
  draw(c.getContext('2d'), w, h);
  const tex = new THREE.CanvasTexture(c);
  if (srgb) tex.colorSpace = THREE.SRGBColorSpace;
  tex.anisotropy = 8;
  return tex;
}
// deterministic random
let seed = 1234567;
const rnd = () => ((seed = (seed * 16807) % 2147483647) / 2147483647);

// rounded-rectangle prism, rounded vertical edges, base at y=0, centred in x/z
function roundedPrism(w, d, h, r, bevel = 0.25) {
  const s = new THREE.Shape();
  const x0 = -w / 2 + bevel, x1 = w / 2 - bevel, y0 = -d / 2 + bevel, y1 = d / 2 - bevel, rr = r - bevel;
  s.moveTo(x0 + rr, y0); s.lineTo(x1 - rr, y0); s.absarc(x1 - rr, y0 + rr, rr, -PI / 2, 0);
  s.lineTo(x1, y1 - rr); s.absarc(x1 - rr, y1 - rr, rr, 0, PI / 2);
  s.lineTo(x0 + rr, y1); s.absarc(x0 + rr, y1 - rr, rr, PI / 2, PI);
  s.lineTo(x0, y0 + rr); s.absarc(x0 + rr, y0 + rr, rr, PI, 1.5 * PI);
  const g = new THREE.ExtrudeGeometry(s, { depth: h - 2 * bevel, bevelEnabled: true, bevelThickness: bevel, bevelSize: bevel, bevelSegments: 3, curveSegments: 12 });
  g.rotateX(-PI / 2); g.translate(0, bevel, 0);
  return g;
}
function add(parent, name, geo, mat, x = 0, y = 0, z = 0, cast = true) {
  const m = new THREE.Mesh(geo, mat); m.name = name; m.position.set(x, y, z);
  m.castShadow = cast; m.receiveShadow = true; parent.add(m); return m;
}
function group(parent, name, x = 0, y = 0, z = 0) { const g = new THREE.Group(); g.name = name; g.position.set(x, y, z); parent.add(g); return g; }
// backfaces (seen through a cutaway) are drawn darker so the shell reads as a hollow casing
function darkBack(m) {
  m.onBeforeCompile = (s) => {
    s.fragmentShader = s.fragmentShader.replace('#include <dithering_fragment>', '#include <dithering_fragment>\nif (!gl_FrontFacing) gl_FragColor.rgb *= 0.45;');
  };
  m.customProgramCacheKey = () => 'darkBack';
  return m;
}

// ---------------------------------------------------------------- textures
const brushTex = canvasTex(512, 512, (g, w, h) => {
  g.fillStyle = '#d0d0d0'; g.fillRect(0, 0, w, h);
  for (let i = 0; i < 2200; i++) {
    const y = rnd() * h, v = 185 + rnd() * 70 | 0;
    g.strokeStyle = `rgba(${v},${v},${v},${0.25 + rnd() * 0.35})`; g.lineWidth = rnd() < 0.8 ? 1 : 2;
    const x = rnd() * w, len = 80 + rnd() * 400;
    for (const ox of [0, -w]) { g.beginPath(); g.moveTo(x + ox, y); g.lineTo(x + ox + len, y); g.stroke(); }   // wraps: seamless tile
  }
}, false);
brushTex.wrapS = brushTex.wrapT = THREE.RepeatWrapping; brushTex.repeat.set(0.12, 0.12);

const woodTex = canvasTex(2048, 1024, (g, w, h) => {
  g.fillStyle = '#b07f52'; g.fillRect(0, 0, w, h);
  const boards = 6;
  for (let b = 0; b < boards; b++) {
    const y0 = b * h / boards, tone = (rnd() - 0.5) * 30;
    g.fillStyle = `rgba(${tone > 0 ? 255 : 0},${tone > 0 ? 220 : 0},${tone > 0 ? 180 : 0},${Math.abs(tone) / 255})`;
    g.fillRect(0, y0, w, h / boards);
    for (let i = 0; i < 70; i++) {
      const yy = y0 + rnd() * h / boards, a = 0.05 + rnd() * 0.12, ph = rnd() * 10, amp = 2 + rnd() * 6;
      g.strokeStyle = `rgba(70,40,18,${a})`; g.lineWidth = 1 + rnd() * 3; g.beginPath();
      for (let x = 0; x <= w; x += 16) g.lineTo(x, yy + Math.sin(x / 170 + ph) * amp);
      g.stroke();
    }
    g.fillStyle = 'rgba(50,28,12,0.5)'; g.fillRect(0, y0, w, 2);
  }
});
const tileTex = canvasTex(1024, 1024, (g, w, h) => {
  // 4 x 8 subway tiles (15 x 7.5 cm), texture covers 60 x 60 cm
  g.fillStyle = '#bdb6aa'; g.fillRect(0, 0, w, h);
  const tw = w / 4, th = h / 8, gr = 5;
  for (let r = 0; r < 8; r++) for (let c = -1; c < 5; c++) {
    const x = c * tw + (r % 2 ? tw / 2 : 0), y = r * th, v = 232 + rnd() * 14 | 0;
    const grad = g.createLinearGradient(0, y, 0, y + th);
    grad.addColorStop(0, `rgb(${v + 6},${v + 4},${v})`); grad.addColorStop(1, `rgb(${v - 14},${v - 16},${v - 20})`);
    g.fillStyle = grad; g.fillRect(x + gr, y + gr, tw - 2 * gr, th - 2 * gr);
  }
});
tileTex.wrapS = tileTex.wrapT = THREE.RepeatWrapping; tileTex.repeat.set(5, 2.5);
const groundsTex = canvasTex(256, 256, (g, w, h) => {
  g.fillStyle = '#7a5032'; g.fillRect(0, 0, w, h);
  for (let i = 0; i < 6000; i++) { const v = rnd(); g.fillStyle = v < 0.5 ? 'rgba(40,22,10,0.5)' : 'rgba(160,110,70,0.35)'; g.fillRect(rnd() * w, rnd() * h, 2, 2); }
});
const grateTex = canvasTex(512, 256, (g, w, h) => {
  g.fillStyle = '#1b1b1d'; g.fillRect(0, 0, w, h);
  g.fillStyle = '#060606';
  for (let x = 14; x < w - 10; x += 14) for (let y = 14; y < h - 10; y += 22) g.fillRect(x, y, 7, 15);
});
const cremaTex = canvasTex(256, 256, (g, w, h) => {
  const gr = g.createRadialGradient(w / 2, h / 2, 10, w / 2, h / 2, w / 2);
  gr.addColorStop(0, '#c98a4a'); gr.addColorStop(0.7, '#a8652c'); gr.addColorStop(1, '#6e3b16');
  g.fillStyle = gr; g.fillRect(0, 0, w, h);
  for (let i = 0; i < 900; i++) { g.fillStyle = `rgba(240,200,150,${rnd() * 0.25})`; g.beginPath(); g.arc(rnd() * w, rnd() * h, rnd() * 3, 0, 7); g.fill(); }
});

// front-panel print (labels + logo) for the upper control face, maps x -16..16, y 24.5..34.3
const PANEL = { x0: -16, x1: 16, y0: 24.5, y1: 34.3 };
const panelTex = canvasTex(2048, 627, (g, w, h) => {
  const px = (x) => (x - PANEL.x0) / (PANEL.x1 - PANEL.x0) * w, py = (y) => (PANEL.y1 - y) / (PANEL.y1 - PANEL.y0) * h;
  g.clearRect(0, 0, w, h);
  g.fillStyle = 'rgba(60,60,62,0.95)'; g.textAlign = 'center';
  g.font = 'italic 600 64px Georgia, serif'; g.fillText('Breville', px(-0.4), py(32.2));
  g.font = '600 22px Helvetica, Arial'; g.fillStyle = 'rgba(40,40,42,0.95)';
  [['POWER', -13], ['GRIND AMOUNT', -9.4], ['FILTER SIZE', -5.9], ['PROGRAM', 5.1], ['1 CUP', 8.7], ['2 CUP', 12.4]]
    .forEach(([s, x]) => g.fillText(s, px(x), py(28.9)));
  g.font = '600 17px Helvetica, Arial';
  [['SINGLE', -7.0], ['DOUBLE', -4.8], ['CLEAN ME', 4.0], ['HOT WATER', 6.6]].forEach(([s, x]) => g.fillText(s, px(x), py(26.1)));
  g.fillText('STEAM', px(6.6), py(25.6));
  g.strokeStyle = 'rgba(40,40,42,0.8)'; g.lineWidth = 3;
  g.beginPath(); g.moveTo(px(-7.0), py(27.9)); g.lineTo(px(-7.0), py(28.3)); g.lineTo(px(-4.8), py(28.3)); g.lineTo(px(-4.8), py(27.9)); g.stroke();
});
const gaugeTex = canvasTex(512, 512, (g, w, h) => {
  const cx = w / 2, cy = h / 2;
  const grd = g.createRadialGradient(cx, cy - 60, 20, cx, cy, 256); grd.addColorStop(0, '#fbfbf8'); grd.addColorStop(1, '#d9d9d4');
  g.fillStyle = grd; g.beginPath(); g.arc(cx, cy, 256, 0, 7); g.fill();
  const ang = (b) => (-135 + 270 * b / 15) * PI / 180;
  const pt = (b, r) => [cx + r * Math.sin(ang(b)), cy - r * Math.cos(ang(b))];
  // espresso range band 8..12 bar
  g.strokeStyle = '#8b8b88'; g.lineWidth = 34; g.beginPath();
  g.arc(cx, cy, 196, ang(8) - PI / 2, ang(12) - PI / 2); g.stroke();
  g.strokeStyle = '#222'; for (let b = 0; b <= 15; b += 0.5) {
    const major = b % 3 === 0; g.lineWidth = major ? 7 : 3;
    const [x0, y0] = pt(b, major ? 168 : 182), [x1, y1] = pt(b, 214); g.beginPath(); g.moveTo(x0, y0); g.lineTo(x1, y1); g.stroke();
  }
  g.fillStyle = '#222'; g.font = '700 44px Helvetica, Arial'; g.textAlign = 'center'; g.textBaseline = 'middle';
  for (let b = 0; b <= 15; b += 3) { const [x, y] = pt(b, 128); g.fillText(String(b), x, y); }
  g.font = '700 26px Helvetica, Arial'; g.fillText('ESPRESSO', cx, cy + 92); g.fillText('RANGE', cx, cy + 122);
  g.font = '600 24px Helvetica, Arial'; g.fillText('BAR', cx, cy - 70);
});

// ---------------------------------------------------------------- materials
const shellClip = new THREE.Plane(new THREE.Vector3(1, 0, 0), 1000);   // cutaway of the outer casing
const pfClip = new THREE.Plane(new THREE.Vector3(1, 0, 0), 1000);      // cutaway of group head + portafilter
const std = (o, clip) => {
  const m = new THREE.MeshStandardMaterial(o);
  if (clip) { m.clippingPlanes = [clip]; m.clipShadows = true; m.side = THREE.DoubleSide; darkBack(m); }
  return m;
};
const steelO = { color: 0xd4d6da, metalness: 1.0, roughness: 0.3, roughnessMap: brushTex, map: brushTex };
const M = {
  steel: std(steelO, shellClip),
  steelPF: std(steelO, pfClip),
  steelFree: std({ ...steelO }),
  chrome: std({ color: 0xe8e8ea, metalness: 1, roughness: 0.12 }, shellClip),
  black: std({ color: 0x18181a, metalness: 0.1, roughness: 0.45 }, shellClip),
  blackPF: std({ color: 0x141416, metalness: 0.1, roughness: 0.4 }, pfClip),
  blackFree: std({ color: 0x161618, metalness: 0.1, roughness: 0.45 }),
  rubber: std({ color: 0x0c0c0c, roughness: 0.8 }),
  grate: std({ map: grateTex, metalness: 0.4, roughness: 0.5 }, shellClip),
  panel: (() => { const m = std({ map: panelTex, transparent: true, roughness: 0.5, metalness: 0, polygonOffset: true, polygonOffsetFactor: -2 }, shellClip); return m; })(),
  gauge: std({ map: gaugeTex, roughness: 0.35, metalness: 0 }, shellClip),
  hopper: (() => { const m = new THREE.MeshPhysicalMaterial({ color: 0xcfc8bd, metalness: 0, roughness: 0.06, transparent: true, opacity: 0.2, depthWrite: false, side: THREE.DoubleSide, clearcoat: 1 }); m.clippingPlanes = [shellClip]; return m; })(),
  tank: new THREE.MeshPhysicalMaterial({ color: 0xe6eef2, roughness: 0.08, transparent: true, opacity: 0.22, depthWrite: false, side: THREE.DoubleSide, clearcoat: 1 }),
  tankWater: new THREE.MeshStandardMaterial({ color: 0x5aa8e0, roughness: 0.1, transparent: true, opacity: 0.38, depthWrite: false }),
  hose: new THREE.MeshPhysicalMaterial({ color: 0xdfe8ee, roughness: 0.2, transparent: true, opacity: 0.35, depthWrite: false }),
  bean: new THREE.MeshStandardMaterial({ color: 0xffffff, roughness: 0.45 }),
  grounds: new THREE.MeshStandardMaterial({ map: groundsTex, color: 0xffffff, roughness: 0.95 }),
  groundsWet: new THREE.MeshStandardMaterial({ color: 0x2e1a0f, roughness: 0.55 }),
  particleG: new THREE.MeshStandardMaterial({ color: 0x6b4126, roughness: 0.9 }),
  water: new THREE.MeshStandardMaterial({ color: 0xffffff, emissive: 0x0a2a44, roughness: 0.1 }),
  waterLayer: new THREE.MeshStandardMaterial({ color: 0x7cc4f0, roughness: 0.05, transparent: true, opacity: 0.0, depthWrite: false }),
  burr: new THREE.MeshStandardMaterial({ color: 0x9a9ca0, metalness: 1, roughness: 0.3, side: THREE.DoubleSide }),
  alu: new THREE.MeshStandardMaterial({ color: 0xc4c8cc, metalness: 0.7, roughness: 0.55, transparent: true, opacity: 0.38, depthWrite: false }),
  coil: new THREE.MeshStandardMaterial({ color: 0xb87333, metalness: 0.9, roughness: 0.3, emissive: 0x000000 }),
  pump: new THREE.MeshStandardMaterial({ color: 0x232325, roughness: 0.5 }),
  brass: new THREE.MeshStandardMaterial({ color: 0xc9a14a, metalness: 1, roughness: 0.3 }),
  ceramic: new THREE.MeshPhysicalMaterial({ color: 0xf6f3ee, roughness: 0.25, clearcoat: 0.8, side: THREE.DoubleSide }),
  coffee: new THREE.MeshStandardMaterial({ color: 0x3a1a08, roughness: 0.25 }),
  crema: new THREE.MeshStandardMaterial({ map: cremaTex, roughness: 0.4 }),
  stream: new THREE.MeshStandardMaterial({ color: 0x6a3410, roughness: 0.15, emissive: 0x1a0800, transparent: true, opacity: 0.95 }),
  led: new THREE.MeshStandardMaterial({ color: 0x331a00, emissive: 0xff9a2a, emissiveIntensity: 1.5 }),
  ledOff: new THREE.MeshStandardMaterial({ color: 0x2a2a2a, roughness: 0.4 }),
  red: new THREE.MeshStandardMaterial({ color: 0xcc2a1a, roughness: 0.4 }),
};

// ---------------------------------------------------------------- environment: kitchen counter
const env = group(scene, 'Kitchen');
const counter = add(env, 'CounterTop', new THREE.BoxGeometry(260, 4, 82), new THREE.MeshStandardMaterial({ map: woodTex, roughness: 0.42, metalness: 0 }), 0, -2, -4, false);
counter.receiveShadow = true;
const cabMat = new THREE.MeshStandardMaterial({ color: 0x5f7a6b, roughness: 0.6 });
add(env, 'Cabinets', new THREE.BoxGeometry(260, 90, 4), cabMat, 0, -49, 33, false);
for (let i = -3; i <= 3; i++) {
  add(env, 'CabinetSeam', new THREE.BoxGeometry(0.6, 86, 0.6), new THREE.MeshStandardMaterial({ color: 0x3c4d43 }), i * 36, -49, 35.1, false);
  add(env, 'CabinetHandle', new THREE.BoxGeometry(14, 1, 1.2), M.steelFree, i * 36 + 18, -12, 35.8, false);
}
add(env, 'BackWall', new THREE.PlaneGeometry(300, 150), new THREE.MeshStandardMaterial({ map: tileTex, roughness: 0.25, metalness: 0 }), 0, 75, -45, false);
// floating shelf with jars and cups
const shelf = group(env, 'WallShelf', 0, 0, 0);
add(shelf, 'ShelfBoard', new THREE.BoxGeometry(110, 3, 18), new THREE.MeshStandardMaterial({ map: woodTex, roughness: 0.5 }), -10, 58, -36);
// a cup builder (also used for the espresso cup)
function cupGeo() {
  const pts = [[0, 0.5], [2.0, 0], [2.7, 0.6], [3.1, 5.2], [2.85, 5.2], [2.45, 0.9], [0, 0.9]].map(([x, y]) => new THREE.Vector2(x, y));
  return new THREE.LatheGeometry(pts, 48);
}
function makeCup(parent, name, x, y, z, rot = 0, saucer = true) {
  const g = group(parent, name, x, y, z); g.rotation.y = rot;
  if (saucer) add(g, name + '_Saucer', new THREE.LatheGeometry([[0, 0], [5.6, 0.2], [5.8, 0.6], [5.5, 0.6], [3.0, 0.35], [0, 0.35]].map(([a, b]) => new THREE.Vector2(a, b)), 48), M.ceramic);
  const by = saucer ? 0.35 : 0;
  add(g, name + '_Cup', cupGeo(), M.ceramic, 0, by, 0);
  const handle = add(g, name + '_Handle', new THREE.TorusGeometry(1.1, 0.28, 12, 24, PI * 1.2), M.ceramic, 3.0, by + 3.0, 0);
  handle.rotation.z = -PI * 0.6;
  return g;
}
makeCup(shelf, 'ShelfCup1', -40, 59.5, -36, 0.4, false);
makeCup(shelf, 'ShelfCup2', -31, 59.5, -34, -0.3, false);
const jarMat = new THREE.MeshPhysicalMaterial({ color: 0xffffff, roughness: 0.05, transparent: true, opacity: 0.25, depthWrite: false, side: THREE.DoubleSide });
add(shelf, 'ShelfJar', new THREE.CylinderGeometry(5, 5, 16, 32, 1, true), jarMat, 12, 67.5, -37);
add(shelf, 'ShelfJarLid', new THREE.CylinderGeometry(5.2, 5.2, 2, 32), new THREE.MeshStandardMaterial({ map: woodTex, roughness: 0.5 }), 12, 76.5, -37);
add(shelf, 'ShelfJarSugar', new THREE.CylinderGeometry(4.8, 4.8, 9, 32), new THREE.MeshStandardMaterial({ color: 0xf2ece0, roughness: 0.9 }), 12, 64.1, -37);

// bean jar on the counter
const beanGeo = new THREE.SphereGeometry(0.42, 10, 8); beanGeo.scale(1, 0.72, 1.35);
const jar = group(env, 'BeanJar', -36, 0, -16);
add(jar, 'BeanJarGlass', new THREE.CylinderGeometry(6, 6, 20, 40, 1, true), jarMat, 0, 10, 0);
add(jar, 'BeanJarLid', new THREE.CylinderGeometry(6.2, 6.2, 2.4, 40), new THREE.MeshStandardMaterial({ map: woodTex, roughness: 0.5 }), 0, 21.2, 0);
{
  const n = 900, im = new THREE.InstancedMesh(beanGeo, M.bean, n), d = new THREE.Object3D(), c = new THREE.Color();
  for (let i = 0; i < n; i++) {
    const a = rnd() * 2 * PI, r = Math.sqrt(rnd()) * 5.4;
    d.position.set(Math.cos(a) * r, 0.5 + rnd() * 13, Math.sin(a) * r); d.rotation.set(rnd() * 6, rnd() * 6, rnd() * 6); d.updateMatrix();
    im.setMatrixAt(i, d.matrix); im.setColorAt(i, c.setHSL(0.06, 0.55, 0.12 + rnd() * 0.08));
  }
  im.name = 'BeanJarBeans'; im.castShadow = true; jar.add(im);
}
// milk jug (stainless), right of the machine
{
  const jug = group(env, 'MilkJug', 30, 0, -27);
  const pts = [[0, 0], [4.2, 0], [4.4, 0.4], [4.3, 6], [3.8, 11], [4.2, 12.2], [4.0, 12.2], [3.6, 11], [4.1, 6], [4.0, 0.6], [0, 0.6]].map(([x, y]) => new THREE.Vector2(x, y));
  add(jug, 'MilkJugBody', new THREE.LatheGeometry(pts, 48), new THREE.MeshStandardMaterial({ color: 0xdadcdf, metalness: 1, roughness: 0.22, side: THREE.DoubleSide }));
  const h = add(jug, 'MilkJugHandle', new THREE.TorusGeometry(3.2, 0.45, 10, 24, PI), M.steelFree, -4.1, 6.5, 0);
  h.rotation.z = PI / 2;
}
// potted plant, back right
{
  const p = group(env, 'Plant', 44, 0, -26);
  add(p, 'PlantPot', new THREE.CylinderGeometry(7, 5.5, 13, 32), new THREE.MeshStandardMaterial({ color: 0xb8653d, roughness: 0.85 }), 0, 6.5, 0);
  add(p, 'PlantSoil', new THREE.CylinderGeometry(6.6, 6.6, 0.5, 32), new THREE.MeshStandardMaterial({ color: 0x2b1d14, roughness: 1 }), 0, 12.6, 0);
  const leafGeo = new THREE.SphereGeometry(1, 12, 8); leafGeo.scale(2.2, 0.35, 9); leafGeo.translate(0, 0, 9);
  const leafMat = new THREE.MeshStandardMaterial({ color: 0x3f7a3a, roughness: 0.55, side: THREE.DoubleSide });
  for (let i = 0; i < 16; i++) {
    const l = add(p, 'PlantLeaf', leafGeo, leafMat, 0, 12.5, 0);
    l.rotation.set(-(0.5 + rnd() * 0.9), i * 2.39, 0, 'YXZ');
    l.scale.setScalar(0.7 + rnd() * 0.5);
  }
}
// tall canister, back left
add(env, 'Canister', new THREE.CylinderGeometry(6.5, 6.5, 22, 40), new THREE.MeshPhysicalMaterial({ color: 0xece6dc, roughness: 0.3, clearcoat: 0.6 }), -52, 11, -32);
add(env, 'CanisterLid', new THREE.CylinderGeometry(6.7, 6.7, 2.5, 40), new THREE.MeshStandardMaterial({ map: woodTex, roughness: 0.5 }), -52, 23.2, -32);

// lights
const hemi = new THREE.HemisphereLight(0xfff1e0, 0x3a2a20, 0.35); scene.add(hemi);
const sun = new THREE.DirectionalLight(0xffe6c8, 2.6);
sun.position.set(-90, 140, 110); sun.target.position.set(0, 15, 0); scene.add(sun, sun.target);
sun.castShadow = true; sun.shadow.mapSize.set(4096, 4096);
Object.assign(sun.shadow.camera, { left: -80, right: 80, top: 80, bottom: -40, near: 50, far: 400 });
sun.shadow.bias = -0.0004; sun.shadow.normalBias = 0.04; sun.shadow.radius = 4;
const rim = new THREE.DirectionalLight(0xcfe0ff, 0.9); rim.position.set(80, 70, -60); scene.add(rim);
const fill = new THREE.PointLight(0xffd7a8, 900, 0, 2); fill.position.set(60, 60, 90); scene.add(fill);

// ---------------------------------------------------------------- the machine (outside)
const machine = group(scene, 'BaristaExpress_BES870');
const bodyTop = 34.3;
for (const [x, z] of [[-14, -13], [14, -13], [-14, 13], [14, 13]]) add(machine, 'Foot', new THREE.CylinderGeometry(1.3, 1.3, 0.8, 20), M.black, x, 0.4, z);
add(machine, 'Base', roundedPrism(33.8, 31.3, 6.0, 2.6), M.steel, 0, 0.8, 0);
add(machine, 'LowerBody', roundedPrism(33.8, 15.0, 17.5, 2.6), M.steel, 0, 6.7, -1.5);
add(machine, 'UpperHead_ControlHousing', roundedPrism(33.8, 24.65, 10.3, 2.6), M.steel, 0, 24.0, 3.325);
// drip tray (bottom front, full width) + grate + Empty Me! indicator
const drip = group(machine, 'DripTray', 0, 0, 0);
add(drip, 'DripTrayBody', roundedPrism(33.0, 11.0, 6.3, 1.4), M.steel, 0, 1.0, 12.0);
const grate = add(drip, 'DripTrayGrate', new THREE.PlaneGeometry(31.4, 9.8), M.grate, 0, 7.32, 12.0); grate.rotation.x = -PI / 2;
add(drip, 'EmptyMeIndicator', new THREE.CylinderGeometry(0.7, 0.7, 0.4, 16), M.red, 13.2, 7.4, 15.6);
add(machine, 'StorageTraySlot', new THREE.BoxGeometry(30, 0.8, 0.4), M.black, 0, 5.4, 6.45);
// cup-warming tray: rails on top right/back
{
  const cw = group(machine, 'CupWarmingTray', 8.6, bodyTop, 3.2);
  add(cw, 'CupWarmerPlate', new THREE.BoxGeometry(15, 0.2, 21), M.steel, 0, 0.1, 0);
  for (const [w, d, x, z] of [[15.6, 0.7, 0, -10.8], [15.6, 0.7, 0, 10.8], [0.7, 22, -7.6, 0], [0.7, 22, 7.6, 0]])
    add(cw, 'CupWarmerRail', new THREE.BoxGeometry(w, 0.9, d), M.chrome, x, 0.55, z);
}
// bean hopper on top-left, sitting on the grinder collar
const HOP = { x: -6.9, z: 3.0 };
const hopper = group(machine, 'BeanHopper', HOP.x, bodyTop, HOP.z);
add(hopper, 'HopperLockingCollar', new THREE.CylinderGeometry(6.3, 6.5, 0.8, 48), M.steel, 0, 0.4, 0);
add(hopper, 'HopperBody_Clear', new THREE.CylinderGeometry(6.9, 5.7, 7.5, 48, 1, true), M.hopper, 0, 0.8 + 3.75, 0, false);
add(hopper, 'HopperLid', new THREE.CylinderGeometry(7.05, 7.0, 1.3, 48), M.black, 0, 8.3 + 0.65, 0);
add(hopper, 'HopperLidKnob', new THREE.CylinderGeometry(1.6, 1.8, 0.5, 32), M.black, 0, 9.8, 0);
// control panel face (front, upper): print, buttons, dial, lights
add(machine, 'FrontPanelPrint', new THREE.PlaneGeometry(32, 9.8), M.panel, 0, 29.4, 15.67, false);
const btnGeo = new THREE.CylinderGeometry(1.15, 1.2, 0.55, 40); btnGeo.rotateX(PI / 2);
const btnFace = new THREE.CircleGeometry(0.85, 32);
const buttons = {};
for (const [name, x] of [['PowerButton', -13], ['FilterSizeButton', -5.9], ['ProgramButton', 5.1], ['OneCupButton', 8.7], ['TwoCupButton', 12.4]]) {
  const b = add(machine, name, btnGeo, M.chrome, x, 30.6, 15.9);
  add(b, name + '_Face', btnFace, M.steel, 0, 0, 0.29);
  buttons[name] = b;
}
{
  const g = new THREE.CylinderGeometry(1.45, 1.5, 1.1, 24); g.rotateX(PI / 2);
  const d = add(machine, 'GrindAmountDial', g, M.steel, -9.4, 30.6, 16.1);
  add(d, 'GrindAmountDialMark', new THREE.BoxGeometry(0.2, 0.8, 0.1), M.black, 0, 0.8, 0.56);
}
for (const [name, x, on] of [['SingleLight', -7.0, false], ['DoubleLight', -4.8, true], ['CleanDescaleLight', 4.0, false], ['SteamHotWaterLight', 6.6, false]]) {
  const g = new THREE.CylinderGeometry(0.32, 0.32, 0.2, 16); g.rotateX(PI / 2);
  add(machine, name, g, on ? M.led : M.ledOff, x, 27.2, 15.75);
}
// pressure gauge (front, upper centre)
const gauge = group(machine, 'PressureGauge', 0, 28.6, 15.65);
{
  const bez = new THREE.TorusGeometry(2.75, 0.32, 16, 64); add(gauge, 'GaugeBezel', bez, M.chrome, 0, 0, 0.35);
  const back = new THREE.CylinderGeometry(2.8, 2.8, 0.4, 64); back.rotateX(PI / 2); add(gauge, 'GaugeHousing', back, M.steel, 0, 0, 0.15);
  add(gauge, 'GaugeFace', new THREE.CircleGeometry(2.55, 64), M.gauge, 0, 0, 0.37, false);
}
const needle = group(gauge, 'GaugeNeedle', 0, 0, 0.45);
add(needle, 'NeedleBlade', new THREE.BoxGeometry(0.12, 2.1, 0.05), new THREE.MeshStandardMaterial({ color: 0xc8261b, roughness: 0.4 }), 0, 0.8, 0, false);
add(needle, 'NeedleHub', new THREE.CylinderGeometry(0.22, 0.22, 0.12, 16).rotateX(PI / 2), M.black, 0, 0, 0.02, false);
// side dials
{
  const g = new THREE.CylinderGeometry(1.6, 1.7, 1.2, 32); g.rotateZ(PI / 2);
  add(machine, 'GrindSizeSelector_LeftSide', g, M.steel, -17.45, 30.6, 9);
  add(machine, 'SteamHotWaterDial_RightSide', g, M.steel, 17.45, 30.6, 9);
  add(machine, 'GrindSizeMark', new THREE.BoxGeometry(0.1, 1.0, 0.2), M.black, -18.08, 31.3, 9);
  add(machine, 'SteamDialMark', new THREE.BoxGeometry(0.1, 1.0, 0.2), M.black, 18.08, 31.3, 9);
}
// grind outlet + hands-free grinding cradle (front left)
const CR = { x: -5.9, z: 11, rim: 19.6 };
add(machine, 'GrindOutlet', roundedPrism(4.2, 4.0, 1.8, 0.8, 0.15), M.steel, CR.x, 22.3, CR.z);
add(machine, 'GrindOutletOpening', new THREE.BoxGeometry(2.4, 0.1, 1.4), M.black, CR.x, 22.27, CR.z);
add(machine, 'GrindCradleRecess', new THREE.BoxGeometry(9.0, 7.8, 0.6), M.black, CR.x, 20.1, 6.3);
add(machine, 'GrindingActivationSwitch', new THREE.BoxGeometry(1.6, 1.2, 0.6), M.chrome, CR.x, 17.6, 6.9);
for (const s of [-1, 1]) add(machine, 'GrindCradleArm', new THREE.BoxGeometry(0.7, 0.7, 6.3), M.black, CR.x + s * 4.2, CR.rim - 0.4, 9.8);
// tamper magnet seat (under the head, left) + group head
add(machine, 'TamperMagnetSeat', new THREE.CylinderGeometry(1.7, 1.7, 0.3, 24), M.black, -13.6, 23.9, 11);
const GH = { x: 5.5, z: 10, bottom: 22.2 };
const groupHead = group(machine, 'GroupHead', GH.x, GH.bottom, GH.z);
add(groupHead, 'GroupHeadCollar', new THREE.CylinderGeometry(3.9, 4.0, 2.0, 48), M.steelPF, 0, 1.0, 0);
add(groupHead, 'GroupHeadGasket', new THREE.TorusGeometry(3.0, 0.22, 10, 48).rotateX(PI / 2), M.blackPF, 0, 0.05, 0);
add(groupHead, 'ShowerScreen', new THREE.CylinderGeometry(2.8, 2.8, 0.1, 48), M.steelPF, 0, 0.1, 0);
add(groupHead, 'GroupHeadMount', new THREE.BoxGeometry(5, 2, 4.2), M.steelPF, 0, 1.0, -3.6);
// hot water outlet + steam wand (front right)
add(machine, 'HotWaterOutlet', new THREE.CylinderGeometry(0.55, 0.5, 1.8, 20), M.chrome, 11.8, 23.1, 11);
{
  const wand = group(machine, 'SteamWand_360Swivel', 0, 0, 0);
  const curve = new THREE.CatmullRomCurve3([[14.3, 23.0, 11], [16.6, 23.3, 12], [18.6, 21.8, 12.6], [19.0, 18, 13], [19.0, 11.5, 13]].map((p) => new THREE.Vector3(...p)));
  add(wand, 'SteamWandTube', new THREE.TubeGeometry(curve, 60, 0.5, 16), M.chrome);
  add(wand, 'SteamWandPivot', new THREE.SphereGeometry(1.0, 20, 16), M.chrome, 14.3, 23.0, 11);
  const grip = add(wand, 'SteamWandGrip', new THREE.CylinderGeometry(0.75, 0.75, 2.4, 20), M.black, 16.1, 23.25, 11.8);
  grip.rotation.z = PI / 2 + 0.05;
  add(wand, 'SteamWandTip', new THREE.CylinderGeometry(0.45, 0.3, 0.9, 16), M.chrome, 19.0, 11.1, 13);
}
// water tank (back, removable, 2 L) with handle and filter
const tank = group(machine, 'WaterTank_2L', 0, 0, 0);
add(tank, 'TankShell', new THREE.BoxGeometry(28, 26.5, 6.2), M.tank, 0, 7.0 + 13.25, -12.3, false);
add(tank, 'TankWater', new THREE.BoxGeometry(27.4, 18, 5.6), M.tankWater, 0, 7.3 + 9, -12.3, false);
add(tank, 'TankLid', new THREE.BoxGeometry(28.2, 0.8, 6.4), M.blackFree, 0, 33.9, -12.3);
add(tank, 'TankHandle', new THREE.TorusGeometry(3, 0.45, 10, 24, PI), M.blackFree, 0, 34.2, -12.3);
add(tank, 'TankWaterFilter', new THREE.CylinderGeometry(1.6, 1.6, 9, 20), new THREE.MeshStandardMaterial({ color: 0x3d4a52, roughness: 0.6 }), -8, 12.5, -12.3);

// ---------------------------------------------------------------- the machine (inside)
const inside = group(machine, 'Internals');
// grinder: hopper throat, conical burrs (inner cone + half outer ring so we can see in), chute to outlet
const BURR_Y = 31.3;
add(inside, 'HopperThroat', new THREE.CylinderGeometry(2.4, 2.0, 1.8, 32, 1, true, 0, PI), M.burr, HOP.x, 33.6, HOP.z);
const coneGeo = new THREE.CylinderGeometry(0.8, 2.3, 2.6, 64, 10);
{
  const p = coneGeo.attributes.position;
  for (let i = 0; i < p.count; i++) {
    const x = p.getX(i), y = p.getY(i), z = p.getZ(i), r = Math.hypot(x, z);
    if (r < 0.05) continue;
    const th = Math.atan2(z, x), k = 1 + 0.09 * Math.sin(16 * th + y * 2.4);
    p.setXYZ(i, x * k, y, z * k);
  }
  coneGeo.computeVertexNormals();
}
const innerBurr = add(inside, 'ConicalBurr_Inner', coneGeo, M.burr, HOP.x, BURR_Y, HOP.z);
{
  const pts = [[2.55, -1.3], [3.5, -1.3], [3.5, 1.3], [1.6, 1.3], [2.55, -1.3]].map(([x, y]) => new THREE.Vector2(x, y));
  add(inside, 'ConicalBurr_OuterRing', new THREE.LatheGeometry(pts, 48, 0, PI), M.burr, HOP.x, BURR_Y, HOP.z);
  add(inside, 'GrinderMotor', new THREE.CylinderGeometry(3.2, 3.2, 4.5, 32), M.pump, HOP.x, 25.9 + 1.5, -4.5);
  add(inside, 'BurrDriveShaft', new THREE.CylinderGeometry(0.35, 0.35, 2.0, 12), M.burr, HOP.x, 29.2, HOP.z);
}
const chuteCurve = new THREE.CatmullRomCurve3([[HOP.x, 29.9, HOP.z], [-6.7, 28.4, 6.0], [-6.2, 25.6, 9.4], [CR.x, 23.6, CR.z], [CR.x, 22.4, CR.z]].map((p) => new THREE.Vector3(...p)));
add(inside, 'GroundsChute', new THREE.TubeGeometry(chuteCurve, 50, 0.95, 16), M.hose, 0, 0, 0, false);

// water path: tank -> 15-bar pump -> (OPV) -> thermocoil -> group head
const TC = { x: 6.5, y: 28.5, z: 1.0 };
const wpPts = [[6.5, 9.6, -12.8], [6.5, 8.6, -10.2], [6.5, 9.6, -8.4], [6.5, 10.5, -7.0], [6.5, 10.5, -3.0], [6.5, 10.5, 1.4], [6.5, 11.6, 3.2], [6.5, 18, 3.4], [6.5, 23.8, 2.0], [TC.x + 2.4, 25.9, TC.z]];
const coilStart = wpPts.length - 1;
for (let i = 1; i <= 100; i++) { const a = i / 100 * 5 * 2 * PI, y = 26.0 + i / 100 * 4.8; wpPts.push([TC.x + 2.4 * Math.cos(a), y, TC.z + 2.4 * Math.sin(a)]); }
const coilEnd = wpPts.length - 1;
wpPts.push([TC.x + 1.0, 31.8, TC.z + 1.0], [6.2, 31.6, 5.5], [5.7, 27.5, 9.4], [GH.x, 24.6, GH.z], [GH.x, 22.4, GH.z]);
const waterCurve = new THREE.CatmullRomCurve3(wpPts.map((p) => new THREE.Vector3(...p)), false, 'centripetal');
// arc-length fractions of milestones
const sOf = (idx) => {
  const target = new THREE.Vector3(...wpPts[idx]); let best = 0, bd = 1e9;
  for (let i = 0; i <= 2000; i++) { const d = waterCurve.getPointAt(i / 2000).distanceTo(target); if (d < bd) { bd = d; best = i / 2000; } }
  return best;
};
const S = { pumpIn: sOf(3), pumpOut: sOf(5), coilIn: sOf(coilStart), coilOut: sOf(coilEnd) };
const sub = (a, b, n) => new THREE.CatmullRomCurve3(Array.from({ length: n + 1 }, (_, i) => waterCurve.getPointAt(a + (b - a) * i / n)));
add(inside, 'Hose_TankToPump', new THREE.TubeGeometry(sub(0, S.pumpIn, 40), 40, 0.55, 12), M.hose, 0, 0, 0, false);
add(inside, 'Hose_PumpToThermocoil', new THREE.TubeGeometry(sub(S.pumpOut, S.coilIn, 60), 60, 0.55, 12), M.hose, 0, 0, 0, false);
add(inside, 'Hose_ThermocoilToGroupHead', new THREE.TubeGeometry(sub(S.coilOut, 1, 60), 60, 0.55, 12), M.hose, 0, 0, 0, false);
add(inside, 'Thermocoil_SteelTube', new THREE.TubeGeometry(sub(S.coilIn, S.coilOut, 400), 400, 0.42, 10), M.coil, 0, 0, 0, false);
add(inside, 'Thermocoil_AluminiumBlock', new THREE.CylinderGeometry(3.3, 3.3, 5.6, 40), M.alu, TC.x, TC.y, TC.z, false);
add(inside, 'Thermocoil_Terminals', new THREE.BoxGeometry(1.2, 1.0, 0.8), M.brass, TC.x - 1.5, TC.y + 3.2, TC.z - 1.5);
const pump = group(inside, 'VibratoryPump_15bar', 6.5, 10.5, -2.8);
{
  const body = new THREE.CylinderGeometry(1.9, 1.9, 6.0, 32); body.rotateX(PI / 2); add(pump, 'PumpBody', body, M.pump);
  const coilRing = new THREE.CylinderGeometry(2.05, 2.05, 2.6, 32); coilRing.rotateX(PI / 2); add(pump, 'PumpSolenoidCoil', coilRing, new THREE.MeshStandardMaterial({ color: 0xb87333, metalness: 0.9, roughness: 0.35 }), 0, 0, -0.6);
  const end = new THREE.CylinderGeometry(0.8, 0.8, 1.6, 16); end.rotateX(PI / 2);
  add(pump, 'PumpInletFitting', end, M.brass, 0, 0, -3.7); add(pump, 'PumpOutletFitting', end, M.brass, 0, 0, 3.7);
}
add(inside, 'OverPressureValve', new THREE.CylinderGeometry(0.7, 0.7, 1.6, 16), M.brass, 7.6, 12.2, 3.3);
{
  const gl = new THREE.CatmullRomCurve3([[4.8, 24.6, 8.2], [3.5, 26.5, 11], [0.6, 28.4, 14.2], [0, 28.6, 15.3]].map((p) => new THREE.Vector3(...p)));
  add(inside, 'GaugeLine', new THREE.TubeGeometry(gl, 30, 0.25, 8), M.brass, 0, 0, 0, false);
}
const heatLight = new THREE.PointLight(0xff6a20, 0, 30, 2); heatLight.position.set(TC.x, TC.y, TC.z); inside.add(heatLight);

// ---------------------------------------------------------------- moving parts
// portafilter: local origin = basket rim centre, handle along +z, two spouts underneath
const pf = group(machine, 'Portafilter_54mm', GH.x, 22.0, GH.z);
{
  const body = [[0, -3.4], [2.0, -3.4], [3.4, -2.8], [3.6, -0.3], [3.6, 0], [2.75, 0], [2.6, -2.2], [0, -2.3]].map(([x, y]) => new THREE.Vector2(x, y));
  add(pf, 'PortafilterBody_Basket', new THREE.LatheGeometry(body, 64), M.steelPF);
  for (const s of [-1, 1]) add(pf, 'PortafilterLug', new THREE.BoxGeometry(1.2, 0.5, 1.6), M.steelPF, s * 4.0, -0.3, 0);
  const neck = add(pf, 'PortafilterNeck', new THREE.CylinderGeometry(0.75, 0.9, 3.2, 20), M.steelPF, 0, -1.9, 4.6);
  neck.rotation.x = PI / 2 - 0.12;
  const grip = add(pf, 'PortafilterHandle', new THREE.CylinderGeometry(1.25, 1.0, 10.5, 28), M.blackPF, 0, -2.85, 11.3);
  grip.rotation.x = PI / 2 - 0.12;
  add(pf, 'SpoutBlock', new THREE.BoxGeometry(3.4, 0.9, 1.6), M.steelPF, 0, -3.8, 0);
  for (const s of [-1, 1]) { const sp = add(pf, 'Spout', new THREE.CylinderGeometry(0.42, 0.32, 1.3, 16), M.steelPF, s * 1.1, -4.85, 0); sp.rotation.z = s * 0.12; }
}
const grounds = add(pf, 'Grounds_Puck', new THREE.CylinderGeometry(2.6, 2.48, 1, 40).translate(0, 0.5, 0), M.grounds, 0, -2.2, 0);
const groundsWet = add(pf, 'Puck_WetLayer', new THREE.CylinderGeometry(2.615, 2.6, 1, 40).translate(0, 0.5, 0), M.groundsWet, 0, -2.2, 0);
const mound = add(pf, 'Grounds_Mound', new THREE.SphereGeometry(2.6, 40, 16, 0, 2 * PI, 0, PI / 2), M.grounds, 0, 0, 0);
const waterLayer = add(pf, 'PreinfusionWater', new THREE.CylinderGeometry(2.62, 2.62, 1, 40).translate(0, 0.5, 0), M.waterLayer, 0, 0, 0, false);
// tamper: local origin = bottom of the 54 mm tamping face
const tamper = group(machine, 'Tamper_54mm', -13.6, 20.2, 11);
add(tamper, 'TamperFace', new THREE.CylinderGeometry(2.58, 2.58, 1.0, 48).translate(0, 0.5, 0), M.steelFree);
add(tamper, 'TamperHandle', new THREE.CylinderGeometry(1.4, 1.75, 2.8, 32).translate(0, 2.4, 0), M.blackFree);
// espresso cup on the drip tray, under the spouts
const CUP = { x: GH.x, y: 7.35, z: GH.z };
const cup = makeCup(machine, 'EspressoCup', CUP.x, CUP.y, CUP.z, -0.5);
const coffeeMesh = add(cup, 'Espresso', new THREE.BufferGeometry(), M.coffee, 0, 0, 0, false);
const cremaMesh = add(cup, 'Crema', new THREE.CircleGeometry(1, 40).rotateX(-PI / 2), M.crema, 0, 0, 0, false);
const streamGeo = new THREE.CylinderGeometry(1, 1, 1, 12, 1, true).translate(0, -0.5, 0);
const streams = [-1, 1].map((s) => add(machine, 'EspressoStream', streamGeo, M.stream, 0, 0, 0, false));

// beans in the hopper + beans dropping into the burrs
const hopperBeans = new THREE.InstancedMesh(beanGeo, M.bean, 700); hopperBeans.name = 'HopperBeans'; hopperBeans.castShadow = true;
{
  const d = new THREE.Object3D(), c = new THREE.Color();
  for (let i = 0; i < 700; i++) {
    const y = rnd() * 5.2, rmax = 5.5 + y * 0.18, a = rnd() * 2 * PI, r = Math.sqrt(rnd()) * rmax;
    d.position.set(HOP.x + Math.cos(a) * r, bodyTop + 1.0 + y, HOP.z + Math.sin(a) * r); d.rotation.set(rnd() * 6, rnd() * 6, rnd() * 6); d.updateMatrix();
    hopperBeans.setMatrixAt(i, d.matrix); hopperBeans.setColorAt(i, c.setHSL(0.06, 0.55, 0.12 + rnd() * 0.08));
  }
}
machine.add(hopperBeans);
const NB = 26, dropBeans = new THREE.InstancedMesh(beanGeo, M.bean, NB); dropBeans.name = 'BeansFalling';
for (let i = 0; i < NB; i++) dropBeans.setColorAt(i, new THREE.Color().setHSL(0.06, 0.55, 0.15));
inside.add(dropBeans);
const NG = 420, groundsP = new THREE.InstancedMesh(new THREE.IcosahedronGeometry(0.09, 0), M.particleG, NG); groundsP.name = 'GroundsParticles';
inside.add(groundsP);
const NW = 520, waterP = new THREE.InstancedMesh(new THREE.SphereGeometry(0.22, 10, 8), M.water, NW); waterP.name = 'WaterParticles';
inside.add(waterP);
const jit = Array.from({ length: 1000 }, () => [rnd() - 0.5, rnd() - 0.5, rnd() - 0.5, rnd()]);

// ---------------------------------------------------------------- labels / titles (DOM overlay, positioned from 3D anchors)
const LABELS = [
  // [text, sub, anchor fn/array, t0, t1, stem px]
  ['Bean hopper', '', [HOP.x, 43.4, HOP.z], 5.9, 10.6, 70],
  ['Conical burrs', '', [HOP.x, 31.8, HOP.z + 1.5], 6.3, 10.6, 150],
  ['Grind outlet', '', [CR.x - 1.2, 22.6, CR.z + 1.5], 11.4, 16.4, 230],
  ['Hands-free cradle', '', [CR.x + 4.2, 19.2, 12.6], 11.8, 16.4, 90],
  ['≈ 18 g', 'fresh grounds', () => pf.localToWorld(new THREE.Vector3(-1.5, 0.8, 0)).toArray(), 13.6, 16.4, 0],
  ['54 mm tamper', '', () => tamper.localToWorld(new THREE.Vector3(0, 3.8, 0)).toArray(), 17.1, 19.5, 90],
  ['Group head', '', [GH.x, 24.2, GH.z + 4], 20.1, 21.8, 120],
  ['2 L water tank', '', [-4, 26, -12.3], 22.6, 25.9, 90],
  ['15-bar pump', '', [6.5, 12.6, -2.8], 23.3, 25.9, 160],
  ['Thermocoil', '≈ 93 °C', [TC.x, TC.y + 3.2, TC.z], 27.0, 31.9, 110],
  ['Pre-infusion', 'low pressure', () => pf.localToWorld(new THREE.Vector3(-1.0, -0.9, 0)).toArray(), 32.8, 35.7, 0],
  ['9 bar', '', [0, 31.2, 16.1], 37.6, 39.7, 70],
  ['Two spouts', '', [GH.x + 1.4, 16.6, GH.z], 40.6, 44.6, 0],
];
const labelEls = LABELS.map(([text, sub, , , , stem]) => {
  const el = document.createElement('div'); el.className = 'label';
  el.innerHTML = `<div class="stem" style="height:${stem}px"></div><div class="txt" style="bottom:${stem + 6}px">${text}${sub ? `<small>${sub}</small>` : ''}</div><div class="dot"></div>`;
  stage.appendChild(el); return el;
});
const titleEl = document.getElementById('title');
const v3 = new THREE.Vector3();
function updateLabels(t) {
  LABELS.forEach(([, , anchor, t0, t1], i) => {
    const el = labelEls[i], o = window01(t, t0, t1, 0.35);
    el.style.opacity = o.toFixed(3);
    if (o <= 0) return;
    v3.fromArray(typeof anchor === 'function' ? anchor() : anchor).project(camera);
    el.style.transform = `translate(${((v3.x + 1) / 2 * W).toFixed(1)}px, ${((1 - v3.y) / 2 * H).toFixed(1)}px)`;
  });
  if (t < 24) { titleEl.innerHTML = 'Inside a Breville<br>Barista Express<div>one shot of espresso, step by step</div>'; titleEl.style.opacity = window01(t, 0.2, 4.8, 0.5).toFixed(3); }
  else { titleEl.innerHTML = '25 seconds<div>18 g  ·  93 °C  ·  9 bar</div>'; titleEl.style.opacity = window01(t, 45.6, 49.2, 0.5).toFixed(3); }
}

// ---------------------------------------------------------------- timeline
// camera keys: [t, px, py, pz, tx, ty, tz, fov]
const CAM = [
  [0.0, 64, 44, 158, 0, 22, 0, 34],
  [4.9, 26, 40, 168, 0, 22, 0, 34],              // hook: hero orbit
  [6.1, -58, 48, 44, HOP.x, 31, 5, 32],           // grind: left cutaway of hopper + burrs
  [10.5, -52, 42, 48, HOP.x, 28, 7, 32],
  [11.6, -22, 28, 66, -5.5, 20, 12, 30],          // dose: front of cradle
  [16.4, -17, 28, 62, -5.5, 20, 13, 30],
  [17.2, -38, 36, 66, -8, 21, 18, 30],            // tamp
  [19.5, -34, 34, 68, -6, 21, 18, 30],
  [20.3, 32, 17, 66, 2, 20, 12, 30],              // lock
  [21.8, 27, 19, 63, 3, 21, 11, 30],
  [22.9, 90, 26, 4, 5, 19, -3, 32],               // pump: right cutaway
  [25.9, 84, 24, 1, 5, 18, -3, 32],
  [26.9, 60, 36, 20, 5, 27, 4, 32],               // thermocoil
  [31.9, 55, 33, 24, 5, 26, 4, 32],
  [33.0, -18, 28, 58, 3, 23, 11, 30],             // pre-infusion: portafilter section + gauge
  [35.7, -15, 28, 55, 3, 23, 11, 30],
  [36.7, -6, 30, 52, 2, 25, 14, 30],              // pressure: gauge
  [39.6, -4, 29, 47, 2, 25, 14, 30],
  [40.6, -12, 33, 46, 5.5, 14, 10, 30],           // extract: spouts + cup
  [44.7, -9, 32, 42, 5.5, 13.6, 10, 30],
  [46.2, 44, 36, 150, 2, 20, 0, 34],              // end: hero with the cup
  [49.2, 54, 38, 158, 2, 20, 0, 34],
];
// portafilter keys: [t, x, y, z, rotY]
const PF = [
  [0, GH.x, 22.0, GH.z, 0], [6.6, GH.x, 22.0, GH.z, 0], [7.2, GH.x, 22.0, GH.z, -0.6], [7.7, GH.x, 19.4, GH.z, -0.6],
  [8.8, CR.x, CR.rim, 24, 0], [11.0, CR.x, CR.rim, 24, 0], [11.8, CR.x, CR.rim, CR.z, 0],    // pushed into the cradle
  [16.6, CR.x, CR.rim, CR.z, 0], [17.2, CR.x, CR.rim, 22, 0], [19.9, CR.x, CR.rim, 22, 0],   // out for tamping
  [20.8, GH.x, 19.4, GH.z, -0.6], [21.2, GH.x, 22.0, GH.z, -0.6], [21.7, GH.x, 22.0, GH.z, 0],  // insert + twist to lock
];
const TAMP = [
  [0, -13.6, 20.2, 11], [16.9, -13.6, 20.2, 11], [17.3, -13.6, 18.4, 16], [17.8, CR.x, 22.4, 22],
];
const PRESS = [17.95, 18.7];      // tamper contact -> fully tamped
const DOSE = [12.1, 15.6];        // grounds falling into the basket
const GRIND_ON = [[5.6, 10.7], [12.0, 15.7]];
const PUCK_H = 1.5, LOOSE_H = 2.2, MOUND_H = 1.6;

function pressureAt(t) {
  let b = 0;
  if (t > 32.4) b = 3.0 * ramp(t, 32.4, 33.3) + 0.12 * Math.sin(t * 9);
  if (t > 36.1) b = lerp(b, 9.0 + 0.12 * Math.sin(t * 7), 1 - Math.pow(1 - clamp01((t - 36.1) / 2.0), 3));
  if (t > 45.1) b *= 1 - ramp(t, 45.1, 46.6);
  return Math.max(0, b);
}
const dummy = new THREE.Object3D();
let lastLevel = -1;

function update(t) {
  // camera
  const c = track(t, CAM);
  camera.position.set(c[0], c[1], c[2]); camera.lookAt(c[3], c[4], c[5]);
  camera.fov = c[6]; camera.updateProjectionMatrix(); camera.updateMatrixWorld();

  // cutaways: left cut for the grinder, right cut for the water path, half-section of group head/portafilter for brewing
  const leftCut = window01(t, 5.4, 10.9, 0.8), rightCut = window01(t, 22.0, 32.5, 0.8);
  if (leftCut > 0) { shellClip.normal.set(1, 0, 0); shellClip.constant = -lerp(-30, HOP.x, leftCut); }
  else if (rightCut > 0) { shellClip.normal.set(-1, 0, 0); shellClip.constant = lerp(30, 3.2, rightCut); }
  else { shellClip.normal.set(1, 0, 0); shellClip.constant = 1000; }
  const pfCut = window01(t, 32.4, 45.0, 0.6);
  pfClip.normal.set(1, 0, 0); pfClip.constant = pfCut > 0 ? -lerp(-10, GH.x, pfCut) : 1000;

  // grinder
  let grindTime = 0; for (const [a, b] of GRIND_ON) grindTime += Math.min(Math.max(t - a, 0), b - a);
  innerBurr.rotation.y = -grindTime * 30;
  const grinding = GRIND_ON.some(([a, b]) => t > a && t < b);
  for (let i = 0; i < NB; i++) {
    const ph = (jit[i][3] + t * 1.4) % 1;
    dummy.position.set(HOP.x + jit[i][0] * 2.2, lerp(bodyTop + 1.2, BURR_Y + 1.2, ph), HOP.z + jit[i][1] * 2.2);
    dummy.rotation.set(jit[i][2] * 6 + t * 3, i, 0); dummy.scale.setScalar(grinding && t < 10.7 ? 1 : 0); dummy.updateMatrix();
    dropBeans.setMatrixAt(i, dummy.matrix);
  }
  dropBeans.instanceMatrix.needsUpdate = true;
  // grounds: 280 along the chute, 140 falling from the outlet into the basket
  const fill = ramp(t, DOSE[0] + 0.2, DOSE[1]);
  const press = ramp(t, PRESS[0], PRESS[1]);
  const looseH = fill * 1.3 >= 1 ? LOOSE_H : LOOSE_H * fill * 1.3;
  const moundH = MOUND_H * clamp01((fill * 1.3 - 1) / 0.3);
  const p1 = clamp01(press * 2), p2 = clamp01(press * 2 - 1);
  const curMound = moundH * (1 - p1), curH = lerp(looseH, PUCK_H, p2);
  const groundsTopLocal = -2.2 + curH + curMound;
  for (let i = 0; i < NG; i++) {
    const j = jit[i]; let vis = 0;
    if (i < 280) {
      const ph = (j[3] + t * 0.9) % 1, p = chuteCurve.getPointAt(ph);
      dummy.position.set(p.x + j[0] * 0.9, p.y + j[1] * 0.5, p.z + j[2] * 0.9);
      vis = grinding && (t < 10.7 || (t > DOSE[0] && t < DOSE[1])) ? 1 : 0;
      if (t < 6.3) vis *= ph < (t - 5.6) / 0.7 ? 1 : 0;   // stream front advances from the burrs
    } else {
      const ph = (j[3] + t * 1.6) % 1, topY = pf.position.y + Math.max(groundsTopLocal, -2.2);
      dummy.position.set(CR.x + j[0] * 1.3, lerp(22.3, topY, ph), CR.z + j[1] * 1.3);
      vis = t > DOSE[0] && t < DOSE[1] ? 1 : 0;
    }
    dummy.rotation.set(j[0] * 9, j[1] * 9, 0); dummy.scale.setScalar(vis); dummy.updateMatrix();
    groundsP.setMatrixAt(i, dummy.matrix);
  }
  groundsP.instanceMatrix.needsUpdate = true;

  // portafilter + tamper
  const p = track(t, PF); pf.position.set(p[0], p[1], p[2]); pf.rotation.y = p[3];
  grounds.visible = fill > 0; grounds.scale.y = Math.max(curH, 0.001);
  mound.visible = curMound > 0.01; mound.position.y = -2.2 + curH; mound.scale.y = Math.max(curMound / 2.6, 0.001);
  let tp;
  if (t < PRESS[0]) tp = track(t, TAMP);
  else if (t < 19.0) tp = [CR.x, pf.position.y + groundsTopLocal, 22];
  else tp = track(t, [[19.0, CR.x, pf.position.y - 2.2 + PUCK_H, 22], [19.35, CR.x, 22.6, 22], [19.85, -13.6, 18.4, 16], [20.3, -13.6, 20.2, 11]]);
  if (t >= PRESS[0] - 0.15 && t < PRESS[0]) tp[1] = Math.max(tp[1], pf.position.y + groundsTopLocal);
  tamper.position.set(tp[0], tp[1], tp[2]);

  // brewing: puck soaks (pre-infusion), pressure, streams, cup fills
  const wet = 0.65 * ramp(t, 32.6, 35.8) + 0.35 * ramp(t, 36.1, 38.2);
  groundsWet.visible = wet > 0.01; groundsWet.scale.y = Math.max(wet * PUCK_H, 0.001); groundsWet.position.y = -2.2 + PUCK_H - wet * PUCK_H;
  const headspace = -(-2.2 + PUCK_H);
  M.waterLayer.opacity = 0.5 * window01(t, 32.5, 45.2, 0.6);
  waterLayer.visible = M.waterLayer.opacity > 0.01; waterLayer.position.y = -2.2 + PUCK_H; waterLayer.scale.y = headspace;
  const bar = pressureAt(t); needle.rotation.z = -(-135 + 270 * bar / 15) * PI / 180;
  const flow = Math.min(ramp(t, 39.4, 40.4), 1 - ramp(t, 44.5, 45.3));
  const levelU = clamp01((t - 39.6) / 5.4);
  const level = 0.9 + 3.4 * levelU;                      // liquid height inside the cup (cup-local)
  const rAt = (y) => 2.45 + 0.4 * (y - 0.9) / 4.3;
  streams.forEach((s, i) => {
    const sx = (i ? 1 : -1) * 1.18;
    const top = pf.localToWorld(new THREE.Vector3(sx, -5.45, 0));
    const bottom = CUP.y + 0.35 + level;
    s.visible = flow > 0.02;
    s.position.copy(top);
    const rr = 0.1 * flow * (1 + 0.12 * Math.sin(t * 23 + i * 2)); s.scale.set(rr, Math.max(top.y - bottom, 0.01), rr);
    s.rotation.z = (i ? -1 : 1) * 0.02;
  });
  if (levelU > 0 && Math.abs(level - lastLevel) > 0.005) {
    coffeeMesh.geometry.dispose();
    coffeeMesh.geometry = new THREE.CylinderGeometry(rAt(level), 2.45, level - 0.9, 40).translate(0, (level - 0.9) / 2 + 0.9 + 0.35, 0);
    lastLevel = level;
  }
  coffeeMesh.visible = cremaMesh.visible = levelU > 0.01;
  cremaMesh.position.y = level + 0.36; cremaMesh.scale.setScalar(rAt(level) - 0.01);

  // water path: front of water advances tank -> pump -> thermocoil -> group head, then keeps flowing during the shot
  const front = t < 22.3 ? 0 : t < 26.1 ? lerp(0, S.pumpOut + 0.04, ramp(t, 22.4, 25.6)) : lerp(S.pumpOut + 0.04, 1, ramp(t, 26.4, 31.4));
  const flowing = t > 22.3 && t < 45.3;
  const showWater = t > 22.3 && t < 32.6;   // only while the casing is cut open
  const hot = new THREE.Color(0xff8a3c), cold = new THREE.Color(0x5ab4ff), col = new THREE.Color();
  for (let i = 0; i < NW; i++) {
    const s = (i / NW + t * 0.09) % 1, vis = showWater && s <= front ? 1 : 0;
    const q = waterCurve.getPointAt(s);
    dummy.position.set(q.x + jit[i][0] * 0.35, q.y + jit[i][1] * 0.35, q.z + jit[i][2] * 0.35);
    dummy.scale.setScalar(vis); dummy.updateMatrix(); waterP.setMatrixAt(i, dummy.matrix);
    const heatU = clamp01((s - S.coilIn) / (S.coilOut - S.coilIn)) * ramp(t, 26.3, 27.5);
    waterP.setColorAt(i, col.copy(cold).lerp(hot, heatU));
  }
  waterP.instanceMatrix.needsUpdate = true; waterP.instanceColor.needsUpdate = true;
  const heat = ramp(t, 26.3, 27.6) * (1 - 0.5 * ramp(t, 32.5, 34)) * (1 - ramp(t, 45, 47));
  M.coil.emissive.setRGB(1.0, 0.18, 0.02).multiplyScalar(heat * 0.55);
  M.coil.metalness = 0.9 - 0.7 * heat; M.coil.roughness = 0.3 + 0.3 * heat;
  M.coil.color.setRGB(0.72, 0.45, 0.2).lerp(new THREE.Color(0.35, 0.08, 0.02), heat);
  heatLight.intensity = heat * 120;
  pump.position.x = 6.5 + (flowing ? 0.03 * Math.sin(t * 360) : 0);

  // button presses: 2 CUP pressed just before the water path starts
  buttons.TwoCupButton.position.z = 15.9 - 0.25 * window01(t, 21.9, 22.5, 0.15);

  scene.updateMatrixWorld();
  updateLabels(t);
}

function renderAt(t) { update(t); renderer.render(scene, camera); }
window.renderAt = renderAt;
window.DURATION = DURATION;

// ---------------------------------------------------------------- player (open index.html; click / space to play with narration)
if (!STILL) {
  const fit = () => { const s = Math.min(innerWidth / W, innerHeight / H); stage.style.transform = `scale(${s})`; };
  addEventListener('resize', fit); fit();
  const vo = document.getElementById('vo'), ui = document.getElementById('ui');
  let playing = false, t0 = 0, start = 0;
  const toggle = () => {
    playing = !playing;
    if (playing) { start = performance.now() / 1000 - t0; vo.currentTime = t0; if (t0 < 48.19) vo.play(); } else vo.pause();
  };
  addEventListener('click', toggle);
  addEventListener('keydown', (e) => {
    if (e.code === 'Space') toggle();
    if (e.code === 'ArrowRight') { t0 = Math.min(DURATION, t0 + 1); start -= 1; }
    if (e.code === 'ArrowLeft') { t0 = Math.max(0, t0 - 1); start += 1; }
  });
  t0 = parseFloat(params.get('t') || '0');
  const loop = () => {
    if (playing) { t0 = !vo.paused && !vo.ended ? vo.currentTime : performance.now() / 1000 - start; if (t0 >= DURATION) { t0 = DURATION; playing = false; } }
    renderAt(t0);
    ui.textContent = `${t0.toFixed(2)} s / ${DURATION} s — click or space to ${playing ? 'pause' : 'play'}, arrows to seek`;
    requestAnimationFrame(loop);
  };
  loop();
}
window.ready = true;

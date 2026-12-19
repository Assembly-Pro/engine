// "Inside an espresso machine" — 1080x1920, 30 fps, 30.3 s (narration + 1 s + 2 s silent hold). Everything is a pure function of time t
// (renderAt(t)), so any frame can be rendered deterministically. Narration timing comes from kit/cues.json.
import * as THREE from 'three';
import { RoomEnvironment } from 'three/addons/environments/RoomEnvironment.js';
import { RoundedBoxGeometry } from 'three/addons/geometries/RoundedBoxGeometry.js';

export const W = 1080, H = 1920, FPS = 30, DURATION = 30.3; // last 2 s: final shot held in silence
const cues = await (await fetch('kit/cues.json')).json();

// ---------- helpers ----------
const clamp = (x, a = 0, b = 1) => Math.min(b, Math.max(a, x));
const ss = (a, b, x) => { const u = clamp((x - a) / (b - a)); return u * u * (3 - 2 * u); };
const lin = (a, b, x) => clamp((x - a) / (b - a));
const rnd = i => { const s = Math.sin(i * 127.1 + 311.7) * 43758.5453; return s - Math.floor(s); };
const V = (x, y, z) => new THREE.Vector3(x, y, z);
const PI = Math.PI;

function canvasTex(w, h, draw, repeat) {
  const c = document.createElement('canvas'); c.width = w; c.height = h;
  draw(c.getContext('2d'), w, h);
  const t = new THREE.CanvasTexture(c); t.colorSpace = THREE.SRGBColorSpace; t.anisotropy = 8;
  if (repeat) { t.wrapS = t.wrapT = THREE.RepeatWrapping; t.repeat.set(...repeat); }
  return t;
}
function mesh(geo, mat, name, parent, pos, shadows = true) {
  const m = new THREE.Mesh(geo, mat);
  if (name) m.name = name;
  if (pos) m.position.copy(pos);
  m.castShadow = shadows; m.receiveShadow = shadows;
  if (parent) parent.add(m);
  return m;
}
// back half (z <= 0) of a cylinder: the cutaway shape
const halfCyl = (r, h, open = true, seg = 40) => new THREE.CylinderGeometry(r, r, h, seg, 1, open, PI / 2, PI);
const halfDisc = (r) => new THREE.CircleGeometry(r, 40, 0, PI).rotateX(-PI / 2);

// ---------- renderer / scene ----------
const stage = document.getElementById('stage');
const renderer = new THREE.WebGLRenderer({ antialias: true, preserveDrawingBuffer: true });
renderer.setPixelRatio(1);
renderer.setSize(W, H);
renderer.toneMapping = THREE.ACESFilmicToneMapping;
renderer.toneMappingExposure = 1.05;
renderer.shadowMap.enabled = true;
renderer.shadowMap.type = THREE.PCFSoftShadowMap;
stage.prepend(renderer.domElement);

const scene = new THREE.Scene();
scene.background = new THREE.Color('#2a1a12');
scene.fog = new THREE.Fog('#3a2418', 16, 42);
const pmrem = new THREE.PMREMGenerator(renderer);
scene.environment = pmrem.fromScene(new RoomEnvironment(), 0.04).texture;
scene.environmentIntensity = 0.55;

const camera = new THREE.PerspectiveCamera(38, W / H, 0.05, 100);

// ---------- lights ----------
scene.add(new THREE.HemisphereLight('#ffe6c8', '#4a2c1a', 0.55));
const key = new THREE.DirectionalLight('#ffd7a8', 2.6);
key.position.set(6, 10, 7);
key.castShadow = true;
key.shadow.mapSize.set(2048, 2048);
Object.assign(key.shadow.camera, { left: -7, right: 7, top: 7, bottom: -7, near: 1, far: 30 });
key.shadow.radius = 5; key.shadow.bias = -0.0004;
scene.add(key);
const rim = new THREE.DirectionalLight('#ffb36b', 2.2);
rim.position.set(-7, 6, -5); scene.add(rim);
const fill = new THREE.DirectionalLight('#c4d4ff', 0.45);
fill.position.set(-6, 3, 8); scene.add(fill);
const wallPool = new THREE.SpotLight('#ffcf94', 60, 22, 0.75, 1, 1.6);
wallPool.position.set(0.5, 9.5, 3.5); wallPool.target.position.set(0, 3.2, -2.2);
scene.add(wallPool, wallPool.target);

// ---------- materials ----------
const M = {
  body: new THREE.MeshStandardMaterial({ color: '#161616', roughness: 0.85, metalness: 0.0 }),
  chrome: new THREE.MeshStandardMaterial({ color: '#e8e8ea', metalness: 1, roughness: 0.12 }),
  chromeDS: new THREE.MeshStandardMaterial({ color: '#e8e8ea', metalness: 1, roughness: 0.18, side: THREE.DoubleSide }),
  darkMetal: new THREE.MeshStandardMaterial({ color: '#2a2a2e', metalness: 0.6, roughness: 0.45 }),
  copper: new THREE.MeshStandardMaterial({ color: '#c8743f', metalness: 1, roughness: 0.3, side: THREE.DoubleSide, emissive: '#ff4a10', emissiveIntensity: 0 }),
  copperGhost: new THREE.MeshStandardMaterial({ color: '#d98a55', metalness: 0.6, roughness: 0.3, transparent: true, opacity: 0.16, depthWrite: false, side: THREE.DoubleSide }),
  walnut: new THREE.MeshStandardMaterial({ color: '#4a2a18', roughness: 0.45 }),
  glass: new THREE.MeshPhysicalMaterial({ color: '#f4fbff', roughness: 0.05, metalness: 0, transparent: true, opacity: 0.12, depthWrite: false, side: THREE.DoubleSide }),
  coldWater: new THREE.MeshStandardMaterial({ color: '#1268d8', emissive: '#0b55c8', emissiveIntensity: 0.9, roughness: 0.1, transparent: true, opacity: 0.95 }),
  hotWater: new THREE.MeshStandardMaterial({ color: '#ffa04a', emissive: '#ff6a1a', emissiveIntensity: 0.6, roughness: 0.1, transparent: true, opacity: 0.88 }),
  pipeGlass: new THREE.MeshStandardMaterial({ color: '#ffffff', roughness: 0.1, metalness: 0.2, transparent: true, opacity: 0.28, depthWrite: false }),
  ceramic: new THREE.MeshPhysicalMaterial({ color: '#fbf6ee', roughness: 0.18, clearcoat: 1, clearcoatRoughness: 0.08 }),
  espresso: new THREE.MeshPhysicalMaterial({ color: '#3a1606', roughness: 0.15, clearcoat: 1, emissive: '#2a0e02', emissiveIntensity: 0.4 }),
  stream: new THREE.MeshPhysicalMaterial({ color: '#6a3010', roughness: 0.1, clearcoat: 1, emissive: '#5a2408', emissiveIntensity: 0.5 }),
  skin: new THREE.MeshPhysicalMaterial({ color: '#e2a27c', roughness: 0.55, sheen: 0.5, sheenColor: '#ffcdb0' }),
};

// ---------- set: counter, backsplash, shelf, props ----------
const woodTex = canvasTex(1024, 1024, (g, w, h) => {
  g.fillStyle = '#8a5a34'; g.fillRect(0, 0, w, h);
  for (let i = 0; i < 260; i++) {
    const y = rnd(i) * h, a = 0.05 + rnd(i + 9) * 0.12;
    g.strokeStyle = rnd(i + 3) > 0.5 ? `rgba(60,30,12,${a})` : `rgba(200,140,90,${a})`;
    g.lineWidth = 1 + rnd(i + 5) * 5; g.beginPath(); g.moveTo(0, y);
    for (let x = 0; x <= w; x += 64) g.lineTo(x, y + Math.sin(x * 0.006 + i) * 10 * rnd(i + 7));
    g.stroke();
  }
  for (let p = 1; p < 4; p++) { g.fillStyle = 'rgba(40,20,8,0.5)'; g.fillRect(0, p * h / 4, w, 3); }
}, [1.5, 1]);
const counter = mesh(new THREE.BoxGeometry(18, 0.5, 6.5), new THREE.MeshStandardMaterial({ map: woodTex, roughness: 0.38 }), 'Counter', scene, V(0, -0.25, 1.05));
mesh(new THREE.BoxGeometry(18, 3, 0.2), new THREE.MeshStandardMaterial({ color: '#3b2216', roughness: 0.7 }), 'CounterFront', scene, V(0, -2, 4.2));

const wallTex = canvasTex(1024, 1536, (g, w, h) => {
  const grd = g.createLinearGradient(0, 0, 0, h * 0.62);
  grd.addColorStop(0, '#6b3f2a'); grd.addColorStop(1, '#a8714c');
  g.fillStyle = grd; g.fillRect(0, 0, w, h);
  const top = h * 0.62, tw = 128, th = 64;
  g.fillStyle = '#d9b48e'; g.fillRect(0, top, w, h - top);
  for (let r = 0; top + r * th < h; r++) for (let c = -1; c * tw < w; c++) {
    const x = c * tw + (r % 2 ? tw / 2 : 0), y = top + r * th, k = rnd(r * 31 + c);
    g.fillStyle = `rgb(${236 - k * 18},${214 - k * 16},${184 - k * 18})`;
    g.fillRect(x + 3, y + 3, tw - 6, th - 6);
    g.fillStyle = 'rgba(255,255,255,0.25)'; g.fillRect(x + 6, y + 6, tw - 12, 6);
  }
  g.fillStyle = '#5a3420'; g.fillRect(0, top - 10, w, 12);
});
mesh(new THREE.PlaneGeometry(24, 18), new THREE.MeshStandardMaterial({ map: wallTex, roughness: 0.55 }), 'Backdrop', scene, V(0, 6.2, -2.2));
// tiles occupy bottom 38% of the 18-unit wall → up to y ≈ 3.6 (wall bottom at -2.8)

const shelf = new THREE.Group(); shelf.name = 'Shelf'; scene.add(shelf);
mesh(new THREE.BoxGeometry(9, 0.18, 1.0), M.walnut, null, shelf, V(0, 6.0, -1.7));
const jarGlass = new THREE.MeshPhysicalMaterial({ color: '#fff', roughness: 0.05, transparent: true, opacity: 0.3 });
const beans = new THREE.MeshStandardMaterial({ color: '#3c1d0c', roughness: 0.7 });
[-3.2, -2.4, 2.6, 3.4].forEach((x, i) => {
  const h = 0.9 + rnd(i) * 0.5;
  mesh(new THREE.CylinderGeometry(0.33, 0.33, h, 32), jarGlass, null, shelf, V(x, 6.09 + h / 2, -1.7));
  mesh(new THREE.CylinderGeometry(0.3, 0.3, h * 0.7, 32), beans, null, shelf, V(x, 6.09 + h * 0.35, -1.7));
  mesh(new THREE.CylinderGeometry(0.35, 0.35, 0.1, 32), M.walnut, null, shelf, V(x, 6.14 + h, -1.7));
});
for (let i = 0; i < 3; i++) mesh(new THREE.CylinderGeometry(0.36, 0.26, 0.42, 32), M.ceramic, null, shelf, V(-0.4, 6.3 + i * 0.4, -1.6));

// pendant lamp
const lamp = new THREE.Group(); lamp.name = 'PendantLamp'; scene.add(lamp);
mesh(new THREE.CylinderGeometry(0.015, 0.015, 6, 8), M.darkMetal, null, lamp, V(-2.6, 10.5, 0.4), false);
mesh(new THREE.ConeGeometry(0.9, 0.8, 40, 1, true), new THREE.MeshStandardMaterial({ color: '#c88a3a', metalness: 0.9, roughness: 0.3, side: THREE.DoubleSide }), null, lamp, V(-2.6, 7.3, 0.4), false);
mesh(new THREE.SphereGeometry(0.22, 24, 16), new THREE.MeshBasicMaterial({ color: '#fff1d0' }), null, lamp, V(-2.6, 6.95, 0.4), false);
const lampLight = new THREE.PointLight('#ffc27a', 8, 9, 1.5); lampLight.position.set(-2.6, 6.7, 0.4); scene.add(lampLight);

// plant
const plant = new THREE.Group(); plant.name = 'Plant'; scene.add(plant);
mesh(new THREE.CylinderGeometry(0.55, 0.42, 1.0, 32), new THREE.MeshStandardMaterial({ color: '#c46a3c', roughness: 0.8 }), null, plant, V(-4.3, 0.5, -1.2));
const leaf = new THREE.MeshStandardMaterial({ color: '#4f7a3a', roughness: 0.6 });
for (let i = 0; i < 14; i++) {
  const a = rnd(i) * PI * 2, r = 0.2 + rnd(i + 2) * 0.45;
  const l = mesh(new THREE.SphereGeometry(0.28 + rnd(i + 4) * 0.12, 16, 12), leaf, null, plant, V(-4.3 + Math.cos(a) * r, 1.2 + rnd(i + 6) * 1.1, -1.2 + Math.sin(a) * r));
  l.scale.set(1, 1.5, 0.5); l.rotation.set(rnd(i) - 0.5, a, rnd(i + 1) - 0.5);
}
// coffee bag
const bag = mesh(new RoundedBoxGeometry(1.1, 1.6, 0.6, 4, 0.08), new THREE.MeshStandardMaterial({
  map: canvasTex(256, 384, (g, w, h) => {
    g.fillStyle = '#b8895a'; g.fillRect(0, 0, w, h);
    g.fillStyle = '#2b1a10'; g.fillRect(30, 140, w - 60, 120);
    g.fillStyle = '#f3d9a8'; g.font = 'bold 44px Georgia'; g.textAlign = 'center'; g.fillText('BEANS', w / 2, 215);
  }), roughness: 0.85,
}), 'CoffeeBag', scene, V(3.3, 0.8, -1.2));
bag.rotation.y = -0.35;

// ---------- the machine ----------
const machine = new THREE.Group(); machine.name = 'EspressoMachine'; scene.add(machine);

// Body shell (can turn into an x-ray "ghost" for cutaways)
const body = new THREE.Group(); body.name = 'Body'; machine.add(body);
const shellParts = [
  mesh(new RoundedBoxGeometry(3.0, 0.32, 2.6, 4, 0.06), M.body, 'Body_Base', body, V(0, 0.16, -0.02)),
  mesh(new RoundedBoxGeometry(3.0, 3.75, 1.55, 4, 0.08), M.body, 'Body_Column', body, V(0, 2.12, -0.55)),
  mesh(new RoundedBoxGeometry(3.0, 1.3, 1.25, 4, 0.08), M.body, 'Body_Head', body, V(0, 3.35, 0.6)),
];
const shellEdges = shellParts.map(p => {
  const e = new THREE.LineSegments(new THREE.EdgesGeometry(p.geometry, 30), new THREE.LineBasicMaterial({ color: '#ffd9a8', transparent: true, opacity: 0 }));
  e.position.copy(p.position); body.add(e); return e;
});
// chrome trim, top rail, drip tray
mesh(new THREE.BoxGeometry(3.04, 0.06, 1.6), M.chrome, null, body, V(0, 4.0, -0.55));
mesh(new THREE.BoxGeometry(3.04, 0.06, 1.28), M.chrome, null, body, V(0, 4.0, 0.6));
const tray = mesh(new THREE.BoxGeometry(2.4, 0.08, 1.15), M.chrome, 'DripTray', body, V(0, 0.36, 0.72));
for (let i = 0; i < 11; i++) mesh(new THREE.BoxGeometry(0.06, 0.02, 1.05), M.darkMetal, null, body, V(-1.0 + i * 0.2, 0.41, 0.72), false);
// steam wand (recognisability)
const wand = new THREE.CatmullRomCurve3([V(1.25, 3.0, 1.0), V(1.42, 2.7, 1.2), V(1.48, 1.6, 1.25)]);
mesh(new THREE.TubeGeometry(wand, 40, 0.05, 12), M.chrome, 'SteamWand', body);
mesh(new THREE.CylinderGeometry(0.1, 0.1, 0.25, 24).rotateX(PI / 2), M.chrome, null, body, V(1.25, 3.0, 1.3));

// Water tank (glass, outside the left of the body)
const tank = new THREE.Group(); tank.name = 'WaterTank'; machine.add(tank);
mesh(new THREE.BoxGeometry(0.8, 3.45, 1.15), M.glass, 'WaterTank_Glass', tank, V(-1.95, 1.9, -0.55), false);
mesh(new THREE.BoxGeometry(0.86, 0.08, 1.21), M.chrome, null, tank, V(-1.95, 3.66, -0.55));
mesh(new THREE.BoxGeometry(0.86, 0.12, 1.21), M.chrome, null, tank, V(-1.95, 0.12, -0.55));
const tankWater = mesh(new THREE.BoxGeometry(0.72, 1, 1.07).translate(0, 0.5, 0), M.coldWater, 'WaterTank_Water', tank, V(-1.95, 0.2, -0.55), false);

// Pump (cutaway housing + spinning impeller)
const pump = new THREE.Group(); pump.name = 'Pump'; pump.position.set(-0.68, 0.95, -0.55); machine.add(pump);
mesh(halfCyl(0.32, 0.72).rotateZ(PI / 2), new THREE.MeshStandardMaterial({ color: '#8a8f99', metalness: 0.9, roughness: 0.35, side: THREE.DoubleSide }), 'Pump_Housing', pump);
mesh(new THREE.CylinderGeometry(0.27, 0.27, 0.5, 32).rotateZ(PI / 2), M.darkMetal, 'Pump_Motor', pump, V(0.6, 0, 0));
const impeller = new THREE.Group(); impeller.name = 'Pump_Impeller'; pump.add(impeller);
for (let i = 0; i < 6; i++) {
  const b = mesh(new THREE.BoxGeometry(0.5, 0.04, 0.26), M.chrome, null, impeller, null, false);
  b.rotation.x = i * PI / 3; b.position.set(0, Math.sin(i * PI / 3) * 0.13, Math.cos(i * PI / 3) * 0.13).multiplyScalar(1);
}
mesh(new THREE.CylinderGeometry(0.05, 0.05, 0.66, 12).rotateZ(PI / 2), M.chrome, null, impeller);
const pumpWater = mesh(new THREE.CylinderGeometry(0.29, 0.29, 0.68, 32, 1, false, PI / 2, PI).rotateZ(PI / 2), M.coldWater, 'Pump_Water', pump, null, false);

// Boiler (vertical, cutaway: back half solid copper, front half faint)
const boiler = new THREE.Group(); boiler.name = 'Boiler'; boiler.position.set(0.3, 2.35, -0.6); machine.add(boiler);
const BR = 0.5, BH = 1.2;
mesh(halfCyl(BR, BH).translate(0, BH / 2, 0), M.copper, 'Boiler_Shell', boiler);
mesh(halfDisc(BR), M.copper, null, boiler);
mesh(halfDisc(BR), M.copper, null, boiler, V(0, BH, 0));
mesh(new THREE.CylinderGeometry(BR, BR, BH, 40, 1, true, -PI / 2, PI).translate(0, BH / 2, 0), M.copperGhost, 'Boiler_Front', boiler, null, false);
const coilCurve = new THREE.Curve(); coilCurve.getPoint = (u, tgt = new THREE.Vector3()) => tgt.set(Math.cos(u * PI * 10) * 0.3, 0.12 + u * 0.75, Math.sin(u * PI * 10) * 0.3);
const coilMat = new THREE.MeshStandardMaterial({ color: '#552010', metalness: 0.5, roughness: 0.4, emissive: '#ff4210', emissiveIntensity: 0 });
mesh(new THREE.TubeGeometry(coilCurve, 300, 0.03, 8), coilMat, 'Boiler_HeatingCoil', boiler);
const boilerWaterMat = M.coldWater.clone(); boilerWaterMat.opacity = 0.72;
const boilerWater = mesh(new THREE.CylinderGeometry(BR * 0.95, BR * 0.95, 1, 40, 1, false, PI / 2, PI).translate(0, 0.5, 0), boilerWaterMat, 'Boiler_Water', boiler, V(0, 0.02, 0), false);
const boilerWaterFace = mesh(new THREE.PlaneGeometry(BR * 1.9, 1).translate(0, 0.5, 0), boilerWaterMat, null, boiler, V(0, 0.02, 0.001), false);
const bubbles = [];
for (let i = 0; i < 26; i++) bubbles.push(mesh(new THREE.SphereGeometry(0.025 + rnd(i) * 0.02, 10, 8), new THREE.MeshBasicMaterial({ color: '#fff3e0', transparent: true, opacity: 0.8 }), null, boiler, null, false));
const glowTex = canvasTex(256, 256, (g, w) => {
  const r = g.createRadialGradient(w / 2, w / 2, 0, w / 2, w / 2, w / 2);
  r.addColorStop(0, 'rgba(255,140,40,1)'); r.addColorStop(0.4, 'rgba(255,90,20,0.45)'); r.addColorStop(1, 'rgba(255,60,0,0)');
  g.fillStyle = r; g.fillRect(0, 0, w, w);
});
const heatGlow = new THREE.Sprite(new THREE.SpriteMaterial({ map: glowTex, blending: THREE.AdditiveBlending, transparent: true, depthWrite: false, opacity: 0 }));
heatGlow.scale.set(2.6, 2.6, 1); heatGlow.position.set(0, 0.6, -0.1); boiler.add(heatGlow);
const boilerLight = new THREE.PointLight('#ff7a2a', 0, 3.5, 1.5); boilerLight.position.set(0, 0.6, 0.2); boiler.add(boilerLight);

// Pipes: glass tube + water core that fills along the path + bright pellets that flow
function pipe(name, pts, mat, r = 0.085) {
  const curve = new THREE.CatmullRomCurve3(pts, false, 'centripetal');
  const g = new THREE.Group(); g.name = name; machine.add(g);
  mesh(new THREE.TubeGeometry(curve, 120, r, 12), M.pipeGlass, null, g, null, false);
  const core = mesh(new THREE.TubeGeometry(curve, 120, r * 0.7, 12), mat, null, g, null, false);
  const pellets = new THREE.InstancedMesh(new THREE.SphereGeometry(r * 0.85, 12, 8), new THREE.MeshBasicMaterial({ color: mat === M.hotWater ? '#ffe2b0' : '#d8f4ff' }), 16);
  g.add(pellets);
  return { curve, core, pellets, set(fillAmt, flow, t) {
    core.geometry.setDrawRange(0, Math.floor(120 * fillAmt) * 12 * 6);
    const m = new THREE.Matrix4(); let n = 0;
    if (flow > 0) for (let i = 0; i < 16; i++) {
      const u = ((t * 0.9 + i / 16) % 1);
      if (u > fillAmt) continue;
      m.makeTranslation(curve.getPointAt(u)); pellets.setMatrixAt(n++, m);
    }
    pellets.count = n; pellets.instanceMatrix.needsUpdate = true;
  } };
}
const pipeTankPump = pipe('Pipe_TankToPump', [V(-1.95, 0.32, -0.3), V(-1.6, 0.45, -0.3), V(-1.25, 0.7, -0.4), V(-1.04, 0.95, -0.55)], M.coldWater);
const pipePumpBoiler = pipe('Pipe_PumpToBoiler', [V(-0.32, 0.95, -0.55), V(0.05, 1.05, -0.45), V(0.3, 1.6, -0.45), V(0.3, 2.37, -0.6)], M.coldWater);
const pipeBoilerHead = pipe('Pipe_BoilerToGroupHead', [V(0.7, 2.6, -0.55), V(0.55, 2.6, 0.1), V(0.2, 2.7, 0.5), V(0, 2.82, 0.75)], M.hotWater);
mesh(new THREE.TubeGeometry(new THREE.CatmullRomCurve3([V(0.0, 3.4, -0.5), V(-0.5, 3.35, 0.4), V(-0.85, 3.35, 1.1)]), 40, 0.03, 8), M.chrome, 'Pipe_ToGauge', machine);

// Pressure gauge
const gauge = new THREE.Group(); gauge.name = 'PressureGauge'; gauge.position.set(-0.85, 3.35, 1.23); machine.add(gauge);
const dialTex = canvasTex(512, 512, (g, w) => {
  const c = w / 2;
  g.fillStyle = '#fbf3e4'; g.beginPath(); g.arc(c, c, c, 0, PI * 2); g.fill();
  const ang = b => (-135 + b * 22.5) * PI / 180 - PI / 2; // 0..12 bar → -135°..+135° from up
  g.lineWidth = 34; g.strokeStyle = '#3fae5a'; g.beginPath(); g.arc(c, c, c * 0.72, ang(8), ang(10)); g.stroke();
  g.strokeStyle = '#d23a2a'; g.beginPath(); g.arc(c, c, c * 0.72, ang(11), ang(12)); g.stroke();
  for (let b = 0; b <= 12; b += 0.5) {
    const a = ang(b), r1 = c * (b % 1 ? 0.8 : 0.76), r2 = c * 0.9;
    g.strokeStyle = '#2a1a10'; g.lineWidth = b % 1 ? 4 : 9;
    g.beginPath(); g.moveTo(c + Math.cos(a) * r1, c + Math.sin(a) * r1); g.lineTo(c + Math.cos(a) * r2, c + Math.sin(a) * r2); g.stroke();
  }
  g.fillStyle = '#2a1a10'; g.font = 'bold 54px Helvetica'; g.textAlign = 'center'; g.textBaseline = 'middle';
  for (let b = 0; b <= 12; b += 3) { const a = ang(b); g.fillText(b, c + Math.cos(a) * c * 0.56, c + Math.sin(a) * c * 0.56); }
  g.font = 'bold 44px Helvetica'; g.fillText('BAR', c, c + c * 0.5);
});
mesh(new THREE.CircleGeometry(0.36, 64), new THREE.MeshStandardMaterial({ map: dialTex, roughness: 0.4 }), 'PressureGauge_Dial', gauge);
mesh(new THREE.TorusGeometry(0.38, 0.05, 16, 64), M.chrome, 'PressureGauge_Bezel', gauge);
mesh(new THREE.CircleGeometry(0.37, 64), new THREE.MeshPhysicalMaterial({ color: '#fff', transparent: true, opacity: 0.08, roughness: 0, clearcoat: 1 }), null, gauge, V(0, 0, 0.04), false);
const needle = new THREE.Group(); needle.name = 'PressureGauge_Needle'; needle.position.z = 0.02; gauge.add(needle);
mesh(new THREE.BoxGeometry(0.025, 0.3, 0.012).translate(0, 0.12, 0), new THREE.MeshStandardMaterial({ color: '#c8221a', roughness: 0.4 }), null, needle, null, false);
mesh(new THREE.CylinderGeometry(0.04, 0.04, 0.03, 20).rotateX(PI / 2), M.chrome, null, needle, null, false);

// Brew button
const button = new THREE.Group(); button.name = 'BrewButton'; button.position.set(0.85, 3.35, 1.23); machine.add(button);
mesh(new THREE.TorusGeometry(0.2, 0.035, 16, 48), M.chrome, 'BrewButton_Bezel', button);
const buttonCapMat = new THREE.MeshPhysicalMaterial({ color: '#f1e6d2', roughness: 0.3, clearcoat: 1, emissive: '#ffb347', emissiveIntensity: 0 });
const buttonCap = mesh(new THREE.CylinderGeometry(0.16, 0.16, 0.12, 40).rotateX(PI / 2), buttonCapMat, 'BrewButton_Cap', button, V(0, 0, 0.06));
const buttonRing = mesh(new THREE.TorusGeometry(0.2, 0.012, 8, 48), new THREE.MeshBasicMaterial({ color: '#ffb347', transparent: true, opacity: 0 }), null, button, V(0, 0, 0.04), false);
// small "BREW" plate under the button
mesh(new THREE.PlaneGeometry(0.42, 0.12), new THREE.MeshBasicMaterial({ map: canvasTex(256, 72, (g) => {
  g.fillStyle = '#1e120c'; g.fillRect(0, 0, 256, 72); g.fillStyle = '#f2d7a8'; g.font = 'bold 46px Helvetica'; g.textAlign = 'center'; g.fillText('BREW', 128, 52);
}) }), null, button, V(0, -0.33, 0.005), false);
// hot-water knob for symmetry
mesh(new THREE.CylinderGeometry(0.12, 0.14, 0.14, 32).rotateX(PI / 2), M.chrome, null, body, V(0, 3.6, 1.29));

// Group head (full version + cutaway half version)
const groupHead = new THREE.Group(); groupHead.name = 'GroupHead'; groupHead.position.set(0, 0, 0.75); machine.add(groupHead);
const ghFull = new THREE.Group(); groupHead.add(ghFull);
mesh(new THREE.CylinderGeometry(0.42, 0.42, 0.22, 48), M.chrome, null, ghFull, V(0, 2.62, 0));
mesh(new THREE.CylinderGeometry(0.47, 0.47, 0.1, 48), M.chrome, null, ghFull, V(0, 2.47, 0));
const ghHalf = new THREE.Group(); groupHead.add(ghHalf);
mesh(halfCyl(0.42, 0.22), M.chromeDS, null, ghHalf, V(0, 2.62, 0));
mesh(halfCyl(0.47, 0.1, false), M.chromeDS, null, ghHalf, V(0, 2.47, 0));
const ghWater = mesh(new THREE.CylinderGeometry(0.09, 0.09, 0.32, 20), M.hotWater, null, ghHalf, V(0, 2.62, -0.1), false);
mesh(halfDisc(0.38), new THREE.MeshStandardMaterial({ color: '#cfcfd4', metalness: 1, roughness: 0.4, side: THREE.DoubleSide }), 'GroupHead_ShowerScreen', ghHalf, V(0, 2.415, 0));

// Portafilter (full + cutaway half). Basket y 2.0..2.42, puck 2.04..2.24
const portafilter = new THREE.Group(); portafilter.name = 'Portafilter'; portafilter.position.set(0, 0, 0.75); machine.add(portafilter);
const pfFull = new THREE.Group(); portafilter.add(pfFull);
mesh(new THREE.CylinderGeometry(0.42, 0.36, 0.42, 48), M.chrome, null, pfFull, V(0, 2.21, 0));
mesh(new THREE.TorusGeometry(0.42, 0.035, 12, 48).rotateX(PI / 2), M.chrome, null, pfFull, V(0, 2.41, 0));
const pfHalf = new THREE.Group(); portafilter.add(pfHalf);
mesh(new THREE.CylinderGeometry(0.42, 0.36, 0.42, 48, 1, true, PI / 2, PI), M.chromeDS, null, pfHalf, V(0, 2.21, 0));
mesh(halfDisc(0.36), M.chromeDS, null, pfHalf, V(0, 2.0, 0));
mesh(new THREE.TorusGeometry(0.42, 0.035, 12, 48, PI).rotateX(-PI / 2), M.chrome, null, pfHalf, V(0, 2.41, 0));
// cut-face rim lines so the section reads
[-1, 1].forEach(s => mesh(new THREE.BoxGeometry(0.045, 0.42, 0.02), M.chrome, null, pfHalf, V(s * 0.39, 2.21, 0), false));
const puckTex = canvasTex(512, 160, (g, w, h) => {
  g.fillStyle = '#5a3418'; g.fillRect(0, 0, w, h);
  for (let i = 0; i < 2600; i++) { const k = rnd(i); g.fillStyle = k > 0.6 ? '#7a4a24' : k > 0.25 ? '#3e220e' : '#9a6436'; g.fillRect(rnd(i + 1) * w, rnd(i + 2) * h, 2 + rnd(i + 3) * 4, 2 + rnd(i + 4) * 3); }
});
const puck = new THREE.Group(); puck.name = 'CoffeePuck'; pfHalf.add(puck);
mesh(new THREE.CylinderGeometry(0.37, 0.355, 0.2, 48, 1, false, PI / 2, PI), new THREE.MeshStandardMaterial({ map: puckTex, roughness: 0.95 }), null, puck, V(0, 2.14, 0));
mesh(new THREE.PlaneGeometry(0.73, 0.2), new THREE.MeshStandardMaterial({ map: puckTex, roughness: 0.95 }), 'CoffeePuck_Section', puck, V(0, 2.14, 0.002));
const wetMat = new THREE.MeshStandardMaterial({ color: '#1a0a03', roughness: 0.3, transparent: true, opacity: 0.85 });
const wet = mesh(new THREE.PlaneGeometry(0.73, 1).translate(0, -0.5, 0), wetMat, 'CoffeePuck_WetFront', puck, V(0, 2.24, 0.004), false);
const headWater = mesh(new THREE.CylinderGeometry(0.4, 0.4, 1, 48, 1, false, PI / 2, PI).translate(0, 0.5, 0), M.hotWater.clone(), 'Portafilter_HeadspaceWater', pfHalf, V(0, 2.24, 0), false);
headWater.material.opacity = 0.6;
const headWaterFace = mesh(new THREE.PlaneGeometry(0.8, 1).translate(0, 0.5, 0), headWater.material, null, pfHalf, V(0, 2.24, 0.003), false);
const showerDrops = [], percDrops = [];
for (let i = 0; i < 26; i++) showerDrops.push(mesh(new THREE.SphereGeometry(0.011, 8, 6).scale(1, 2.6, 1), new THREE.MeshBasicMaterial({ color: '#ff9c4a' }), null, pfHalf, null, false));
for (let i = 0; i < 60; i++) percDrops.push(mesh(new THREE.SphereGeometry(0.008, 8, 6).scale(1, 1.8, 1), new THREE.MeshBasicMaterial({ color: '#ffb347' }), null, pfHalf, null, false));
// shared parts: spout block, two spouts, handle
mesh(new THREE.CylinderGeometry(0.2, 0.14, 0.14, 32), M.chrome, 'Portafilter_SpoutBlock', portafilter, V(0, 1.93, 0));
const spoutL = mesh(new THREE.CylinderGeometry(0.045, 0.035, 0.2, 16), M.chrome, 'Spout_L', portafilter, V(-0.13, 1.79, 0));
const spoutR = mesh(new THREE.CylinderGeometry(0.045, 0.035, 0.2, 16), M.chrome, 'Spout_R', portafilter, V(0.13, 1.79, 0));
spoutL.rotation.z = -0.2; spoutR.rotation.z = 0.2;
const handle = new THREE.Group(); handle.name = 'Portafilter_Handle'; handle.position.set(0, 2.2, 0); handle.rotation.y = 0.9; portafilter.add(handle);
mesh(new THREE.CylinderGeometry(0.07, 0.07, 0.35, 20).rotateX(PI / 2), M.chrome, null, handle, V(0, 0, 0.55));
mesh(new THREE.CapsuleGeometry(0.1, 0.95, 8, 20).rotateX(PI / 2 - 0.12), M.walnut, null, handle, V(0, -0.07, 1.25));

// Cup + saucer + espresso
const cup = new THREE.Group(); cup.name = 'Cup'; machine.add(cup);
const CUP_ON_TRAY = V(0, 0.4, 0.75), CUP_ON_COUNTER = V(1.15, 0.0, 2.35);
const cupProfile = [[0.0, 0.0], [0.2, 0.0], [0.24, 0.03], [0.3, 0.3], [0.33, 0.6], [0.335, 0.63], [0.3, 0.63], [0.28, 0.6], [0.22, 0.12], [0.0, 0.1]].map(p => new THREE.Vector2(p[0], p[1]));
mesh(new THREE.LatheGeometry(cupProfile, 64), M.ceramic, 'Cup_Body', cup, V(0, 0.04, 0));
const cupHandle = mesh(new THREE.TorusGeometry(0.13, 0.035, 12, 32, PI * 1.3), M.ceramic, 'Cup_Handle', cup, V(0.36, 0.38, 0));
cupHandle.rotation.z = -PI * 0.65;
mesh(new THREE.LatheGeometry([[0, 0], [0.5, 0], [0.55, 0.05], [0.52, 0.06], [0.3, 0.03], [0, 0.03]].map(p => new THREE.Vector2(p[0], p[1])), 64), M.ceramic, 'Cup_Saucer', cup);
const innerR = y => 0.22 + (0.28 - 0.22) * clamp((y - 0.12) / 0.48); // inner radius at height y (cup space)
const liquid = mesh(new THREE.BufferGeometry(), M.espresso, 'Cup_Espresso', cup, V(0, 0.04, 0), false);
const cremaTex = canvasTex(512, 512, (g, w) => {
  const c = w / 2, r = g.createRadialGradient(c, c, 0, c, c, c);
  r.addColorStop(0, '#d79a4e'); r.addColorStop(0.7, '#c7843c'); r.addColorStop(1, '#8a4f1f');
  g.fillStyle = r; g.fillRect(0, 0, w, w);
  for (let i = 0; i < 900; i++) {
    const a = rnd(i) * PI * 2, d = Math.sqrt(rnd(i + 1)) * c;
    g.fillStyle = rnd(i + 2) > 0.5 ? 'rgba(120,60,20,0.35)' : 'rgba(250,210,140,0.35)';
    g.beginPath(); g.ellipse(c + Math.cos(a) * d, c + Math.sin(a) * d, 3 + rnd(i + 3) * 8, 2 + rnd(i + 4) * 3, a, 0, PI * 2); g.fill();
  }
});
const crema = mesh(new THREE.CircleGeometry(1, 64).rotateX(-PI / 2), new THREE.MeshPhysicalMaterial({ map: cremaTex, roughness: 0.35, clearcoat: 0.6, transparent: true, opacity: 0 }), 'Cup_Crema', cup, null, false);
// soft steam rising from the cup (last line only)
const steamTex = canvasTex(128, 128, (g, w) => {
  const r = g.createRadialGradient(w / 2, w / 2, 0, w / 2, w / 2, w / 2);
  r.addColorStop(0, 'rgba(255,255,255,0.55)'); r.addColorStop(0.5, 'rgba(255,255,255,0.18)'); r.addColorStop(1, 'rgba(255,255,255,0)');
  g.fillStyle = r; g.fillRect(0, 0, w, w);
});
const steam = new THREE.Group(); steam.name = 'Cup_Steam'; cup.add(steam);
const steamPuffs = [];
for (let i = 0; i < 18; i++) {
  const sp = new THREE.Sprite(new THREE.SpriteMaterial({ map: steamTex, transparent: true, depthWrite: false, opacity: 0 }));
  steam.add(sp); steamPuffs.push(sp);
}
function setSteam(t, k) {
  steam.visible = k > 0.001;
  steamPuffs.forEach((sp, i) => {
    const u = (t * 0.32 + i / steamPuffs.length) % 1;         // 0 → 1 over ~3 s per puff
    sp.position.set(Math.sin(t * 1.3 + i * 2.1) * 0.06 * (0.3 + u) + (rnd(i) - 0.5) * 0.12, 0.62 + u * 1.1, (rnd(i + 30) - 0.5) * 0.12);
    sp.scale.setScalar(0.3 + u * 0.4);
    sp.material.opacity = k * 0.65 * ss(0, 0.04, u) * (1 - ss(0.35, 1, u));
  });
}
let lastFill = -1;
function setCupFill(f) {
  if (Math.abs(f - lastFill) < 1e-4) return; lastFill = f;
  const top = 0.1 + f * 0.45;
  liquid.geometry.dispose();
  liquid.geometry = new THREE.CylinderGeometry(innerR(top) - 0.005, 0.215, top - 0.1, 48).translate(0, (top + 0.1) / 2, 0);
  liquid.visible = f > 0.005;
  crema.position.y = 0.04 + top + 0.002; crema.scale.setScalar(innerR(top) - 0.006);
}
// two streams of espresso from the spouts (world space, inside machine group)
const streams = [-1, 1].map(s => mesh(new THREE.CylinderGeometry(0.022, 0.026, 1, 16).translate(0, -0.5, 0), M.stream, s < 0 ? 'Stream_L' : 'Stream_R', machine, V(s * 0.15, 1.69, 0.75), false));
const spoutDrops = [];
for (let i = 0; i < 8; i++) spoutDrops.push(mesh(new THREE.SphereGeometry(0.03, 12, 8).scale(1, 1.4, 1), M.stream, null, machine, null, false));

// Finger (presses the brew button)
const finger = new THREE.Group(); finger.name = 'Finger'; scene.add(finger);
mesh(new THREE.CapsuleGeometry(0.105, 0.75, 8, 20).rotateX(PI / 2), M.skin, null, finger, V(0, 0, 0.5));
mesh(new RoundedBoxGeometry(0.6, 0.32, 0.9, 4, 0.14), M.skin, null, finger, V(0.18, -0.1, 1.35));
mesh(new THREE.CapsuleGeometry(0.1, 0.5, 8, 16).rotateX(PI / 2 - 0.5), M.skin, null, finger, V(0.32, -0.22, 0.9));
mesh(new THREE.BoxGeometry(0.14, 0.02, 0.16), new THREE.MeshStandardMaterial({ color: '#f0c0a8', roughness: 0.3 }), null, finger, V(0, 0.095, 0.17), false); // nail

// ---------- timeline ----------
const T = Object.fromEntries(cues.cues.map(c => [c.id, c]));
const PRESS_T = 1.55;           // finger contacts the button
// Camera shots: each shot = list of keys {t, p (position), g (target), f (fov)}; a new shot = a hard cut.
const shots = [
  [{ t: 0, p: V(5.6, 4.3, 10.4), g: V(-0.1, 2.3, 0), f: 38 }, { t: 4.06, p: V(3.4, 3.9, 6.9), g: V(0.25, 2.6, 0.6), f: 38 }],
  [{ t: 4.06, p: V(-2.2, 2.4, 6.9), g: V(-1.15, 1.45, -0.5), f: 36 }, { t: 6.23, p: V(-1.9, 2.3, 6.2), g: V(-1.1, 1.4, -0.5), f: 36 }],
  [{ t: 6.23, p: V(0.5, 4.5, 5.6), g: V(0.3, 2.95, -0.6), f: 30 }, { t: 9.72, p: V(0.45, 4.3, 4.9), g: V(0.3, 2.95, -0.6), f: 30 }],
  [{ t: 9.72, p: V(-0.4, 3.45, 4.2), g: V(-0.8, 3.3, 1.2), f: 32 }, { t: 13.8, p: V(-0.7, 3.37, 3.0), g: V(-0.85, 3.3, 1.2), f: 32 }],
  [{ t: 13.8, p: V(-0.35, 2.6, 6.2), g: V(0, 2.2, 0.75), f: 30 }, { t: 16.9, p: V(-0.25, 2.5, 5.1), g: V(0, 2.18, 0.75), f: 30 },
   { t: 19.8, p: V(-0.2, 2.4, 4.6), g: V(0, 2.12, 0.75), f: 30 }],
  [{ t: 19.8, p: V(-0.3, 2.3, 2.05), g: V(0, 0.85, 0.75), f: 40 }, { t: 23.0, p: V(-0.25, 2.2, 1.9), g: V(0, 0.88, 0.75), f: 40 }],
  [{ t: 23.0, p: V(2.0, 1.5, 3.4), g: V(0, 1.25, 0.75), f: 34 }, { t: 25.36, p: V(1.6, 1.4, 3.1), g: V(0, 1.25, 0.75), f: 34 }],
  [{ t: 25.36, p: V(4.0, 2.8, 9.2), g: V(0.4, 1.8, 1.0), f: 36 }, { t: 28.3, p: V(3.4, 2.4, 7.9), g: V(0.5, 1.6, 1.2), f: 36 }],
];
function cameraAt(t) {
  let shot = shots[0];
  for (const s of shots) if (t >= s[0].t) shot = s;
  let a = shot[0], b = shot[0];
  for (let i = 0; i < shot.length - 1; i++) if (t >= shot[i].t) { a = shot[i]; b = shot[i + 1]; }
  const u = ss(a.t, b.t, t);
  camera.position.lerpVectors(a.p, b.p, u);
  camera.fov = a.f + (b.f - a.f) * u; camera.updateProjectionMatrix();
  camera.lookAt(new THREE.Vector3().lerpVectors(a.g, b.g, u));
}

function setGhost(k) {
  for (const p of shellParts) {
    const m = p.material;
    const want = k > 0.001;
    if (m.transparent !== want) { m.transparent = want; m.depthWrite = !want; m.needsUpdate = true; }
    m.opacity = 1 - 0.88 * k;
    p.castShadow = !want;
  }
  shellEdges.forEach(e => (e.material.opacity = 0.7 * k));
}

const coldCol = new THREE.Color('#3fb6ff'), hotCol = new THREE.Color('#ffa04a');
const coldEm = new THREE.Color('#1a7fd0'), hotEm = new THREE.Color('#ff6a1a');

const chip = document.getElementById('chip');
const chipText = {
  hook: 'INSIDE AN <b>ESPRESSO</b> MACHINE', pump: '<b>PUMP</b> · COLD WATER', boiler: 'BOILER · <b>93 °C</b>',
  pressure: '<b>9 BAR</b> = 9× THE AIR', puck: 'HOT WATER → <b>PUCK</b>', extract: '<b>~25 s</b> THROUGH THE COFFEE',
  crema: 'GOLDEN <b>CREMA</b>', pour: '<b>TWO</b> STREAMS', end: 'YOUR <b>ESPRESSO</b>',
};

export function renderAt(t) {
  // finger + button
  const approach = ss(0.5, PRESS_T, t), push = ss(PRESS_T, PRESS_T + 0.18, t) * (1 - ss(2.9, 3.1, t)), leave = ss(3.1, 3.9, t);
  const away = Math.max(1 - approach, leave);
  finger.visible = t < 4.0;
  finger.position.set(0.85 + away * 0.9, 3.35 - away * 0.6, 1.23 + 0.12 + 0.02 - push * 0.07 + away * 2.6);
  buttonCap.position.z = 0.06 - push * 0.07;
  const on = ss(PRESS_T + 0.1, PRESS_T + 0.4, t) * (1 - ss(25.0, 25.4, t));
  buttonCapMat.emissiveIntensity = on * 1.6; buttonRing.material.opacity = on;

  // water path
  const pumpOn = t > 4.1 && t < 25.3;
  impeller.rotation.x = clamp(t - 4.1, 0, 21.2) * 14;
  pumpWater.visible = t > 5.1;
  tankWater.scale.y = 3.0 - 0.35 * lin(4.1, 25, t);
  pipeTankPump.set(ss(4.1, 5.5, t), pumpOn, t);
  pipePumpBoiler.set(ss(5.6, 6.9, t), pumpOn, t);
  const level = ss(6.7, 8.6, t);
  boilerWater.scale.y = boilerWaterFace.scale.y = Math.max(0.001, level * BH * 0.85);
  boilerWater.visible = boilerWaterFace.visible = level > 0.01;
  const heat = ss(7.0, 8.8, t);
  boilerWaterMat.color.lerpColors(coldCol, hotCol, heat); boilerWaterMat.emissive.lerpColors(coldEm, hotEm, heat);
  coilMat.emissiveIntensity = heat * 3.2;
  M.copper.emissiveIntensity = heat * 0.35;
  heatGlow.material.opacity = heat * 0.9 * (0.92 + 0.08 * Math.sin(t * 6));
  boilerLight.intensity = heat * 5;
  bubbles.forEach((b, i) => {
    const top = 0.02 + level * BH * 0.85, u = (t * (0.5 + rnd(i) * 0.5) + rnd(i + 50)) % 1;
    const y = 0.12 + u * (top - 0.12);
    b.visible = heat > 0.3 && y < top - 0.03;
    const a = rnd(i + 7) * PI * 2, r = rnd(i + 9) * 0.38;
    b.position.set(Math.cos(a) * r, y, -Math.abs(Math.sin(a) * r) + 0.03);
  });
  pipeBoilerHead.set(ss(12.4, 13.9, t), t > 13.9 && t < 25.3, t);

  // pressure needle: rises to 9 bar with a small settle
  const p = 9 * ss(10.0, 11.3, t) + 0.35 * Math.sin(clamp(t - 11.3, 0, 1.2) * 7) * Math.exp(-(t - 11.3) * 2.5) * (t > 11.3) - 9 * ss(25.0, 25.6, t);
  needle.rotation.z = -(-135 + p * 22.5) * PI / 180;

  // portafilter cutaway (only in the puck/extract shot)
  const cut = t >= 13.8 && t < 19.8;
  pfFull.visible = ghFull.visible = !cut; pfHalf.visible = ghHalf.visible = cut;
  ghWater.visible = t > 13.95;
  const head = ss(14.3, 15.4, t) * (1 - 0.5 * ss(17.5, 19.5, t));
  headWater.scale.y = headWaterFace.scale.y = Math.max(0.001, head * 0.16);
  headWater.visible = headWaterFace.visible = head > 0.01;
  showerDrops.forEach((d, i) => {
    const u = (t * 2.2 + rnd(i)) % 1;
    d.visible = t > 13.95 && t < 19.6;
    d.position.set((rnd(i + 3) - 0.5) * 0.68, 2.41 - u * 0.17, -0.02 - rnd(i + 5) * 0.3);
  });
  const wetK = ss(15.2, 18.6, t);
  wet.scale.y = Math.max(0.001, wetK * 0.2); wet.visible = wetK > 0.01;
  percDrops.forEach((d, i) => {
    const u = (t * (0.45 + rnd(i) * 0.3) + rnd(i + 20)) % 1, depth = u * 0.2;
    d.visible = t > 15.6 && depth < wetK * 0.2 + 0.01;
    d.position.set((rnd(i + 11) - 0.5) * 0.66 + Math.sin(t * 3 + i) * 0.01, 2.235 - depth, 0.012);
  });

  // pour: streams 19.4 → 25.2, cup fills, crema forms
  const sGrow = ss(19.3, 19.7, t), sStop = ss(24.9, 25.25, t);
  const fillF = 1 - (1 - lin(19.5, 25.0, t)) ** 2;
  const onTray = t < 25.36;
  cup.position.copy(onTray ? CUP_ON_TRAY : CUP_ON_COUNTER);
  setCupFill(onTray ? fillF : 1);
  const surfaceY = CUP_ON_TRAY.y + 0.04 + 0.1 + fillF * 0.45;
  streams.forEach(s => {
    const len = (1.69 - surfaceY) * sGrow;
    s.visible = onTray && sGrow > 0.01 && sStop < 0.99;
    s.scale.set(1 - sStop * 0.7 + 0.06 * Math.sin(t * 9 + s.position.x * 40), Math.max(0.01, len), 1);
    s.position.y = 1.69 - sStop * (1.69 - surfaceY) * 0.9;
    s.scale.y = Math.max(0.01, len * (1 - sStop * 0.9));
  });
  spoutDrops.forEach((d, i) => {
    const s = i % 2 ? 1 : -1, u = (t * 1.6 + rnd(i)) % 1;
    d.visible = t > 18.7 && t < 19.4;
    d.position.set(s * 0.15, 1.69 - u * (1.69 - (CUP_ON_TRAY.y + 0.2)), 0.75);
  });
  crema.material.opacity = onTray ? ss(19.9, 21.3, t) : 1;
  setSteam(t, ss(T.end.start_s, T.end.start_s + 0.5, t));

  // shell ghost for the inside shots (pump + boiler)
  setGhost(t >= 4.06 && t < 9.72 ? ss(4.06, 4.5, t) : 0);

  cameraAt(t);
  renderer.render(scene, camera);

  // caption chip
  const cue = cues.cues.find(c => t >= c.start_s && t < c.end_s + 0.25) || (t >= T.end.start_s ? T.end : null);
  if (cue) {
    chip.innerHTML = chipText[cue.id];
    chip.style.opacity = ss(cue.start_s, cue.start_s + 0.2, t);
  } else chip.style.opacity = 0;
}

window.renderAt = renderAt;
window.scene = scene;
window.sceneReady = true;
renderAt(0);

// interactive playback with the narration (not used for stills)
const vo = document.getElementById('vo');
document.getElementById('play').onclick = () => {
  vo.currentTime = 0; vo.play(); const t0 = performance.now();
  const loop = () => { const t = (performance.now() - t0) / 1000; renderAt(Math.min(t, DURATION)); if (t < DURATION) requestAnimationFrame(loop); };
  loop();
};

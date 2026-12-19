// "Inside an espresso machine" — 1080x1920, 30 fps, 30.276 s (narration 27.276 s + 1 s + 2 s held final shot in silence).
// Everything is a pure function of time t: window.renderAt(t) draws that exact frame.
import * as THREE from 'three';
import { RoundedBoxGeometry } from 'three/addons/geometries/RoundedBoxGeometry.js';
import { RoomEnvironment } from 'three/addons/environments/RoomEnvironment.js';

export const W = 1080, H = 1920, FPS = 30, DURATION = 30.276; // last 2 s: final shot held (camera move still ends at 28.276)

// ---------- helpers ----------
const clamp = (x, a = 0, b = 1) => Math.min(b, Math.max(a, x));
const ss = (a, b, t) => { const x = clamp((t - a) / (b - a)); return x * x * (3 - 2 * x); };
const lerp = (a, b, u) => a + (b - a) * u;
const V = (x, y, z) => new THREE.Vector3(x, y, z);
const frac = (x) => x - Math.floor(x);
function rng(seed) { return () => { seed |= 0; seed = seed + 0x6D2B79F5 | 0; let t = Math.imul(seed ^ seed >>> 15, 1 | seed); t = t + Math.imul(t ^ t >>> 7, 61 | t) ^ t; return ((t ^ t >>> 14) >>> 0) / 4294967296; }; }

function canvasTex(w, h, draw, repeat) {
  const c = document.createElement('canvas'); c.width = w; c.height = h;
  const g = c.getContext('2d'); draw(g, w, h);
  const t = new THREE.CanvasTexture(c); t.colorSpace = THREE.SRGBColorSpace; t.anisotropy = 8;
  if (repeat) { t.wrapS = t.wrapT = THREE.RepeatWrapping; t.repeat.set(...repeat); }
  t.userData.g = g; return t;
}

// ---------- renderer / scene ----------
const canvas = document.getElementById('c');
const renderer = new THREE.WebGLRenderer({ canvas, antialias: true, preserveDrawingBuffer: true });
renderer.setPixelRatio(1); renderer.setSize(W, H, false);
renderer.toneMapping = THREE.ACESFilmicToneMapping; renderer.toneMappingExposure = 0.95;
renderer.shadowMap.enabled = true; renderer.shadowMap.type = THREE.PCFSoftShadowMap;
renderer.localClippingEnabled = true;

const scene = new THREE.Scene();
scene.background = new THREE.Color(0x1e130d);
scene.fog = new THREE.Fog(0x1e130d, 3.5, 8);
scene.environment = new THREE.PMREMGenerator(renderer).fromScene(new RoomEnvironment(), 0.04).texture;
scene.environmentIntensity = 0.45;
const camera = new THREE.PerspectiveCamera(40, W / H, 0.01, 50);

function mesh(geo, mat, pos, parent = scene, name) {
  const m = new THREE.Mesh(geo, mat); if (pos) m.position.copy(pos);
  if (name) m.name = name; parent.add(m); return m;
}
const shadowy = (o) => o.traverse(m => { if (m.isMesh) { m.castShadow = true; m.receiveShadow = true; } });

// ---------- materials ----------
const M = {
  chrome: new THREE.MeshStandardMaterial({ color: 0xe8e8e8, metalness: 1, roughness: 0.12 }),
  brushed: new THREE.MeshStandardMaterial({ color: 0xc9c9c9, metalness: 1, roughness: 0.32 }),
  black: new THREE.MeshStandardMaterial({ color: 0x1b1715, roughness: 0.45 }),
  copper: new THREE.MeshStandardMaterial({ color: 0xd08250, metalness: 1, roughness: 0.28, side: THREE.DoubleSide }),
  brass: new THREE.MeshStandardMaterial({ color: 0xc9a050, metalness: 1, roughness: 0.3, side: THREE.DoubleSide }),
  glass: new THREE.MeshPhysicalMaterial({ color: 0xffffff, roughness: 0.05, transparent: true, opacity: 0.22, depthWrite: false, side: THREE.DoubleSide }),
  water: new THREE.MeshStandardMaterial({ color: 0x5ab8ff, emissive: 0x1c6fd6, emissiveIntensity: 0.55, roughness: 0.1, transparent: true, opacity: 0.8, side: THREE.DoubleSide }),
  ceramic: new THREE.MeshPhysicalMaterial({ color: 0xfaf6ef, roughness: 0.18, clearcoat: 1, side: THREE.DoubleSide }),
  skin: new THREE.MeshStandardMaterial({ color: 0xe0a882, roughness: 0.55 }),
};

// clipping planes (world space). Cutaway of the shell: cut where z>0.12 AND x<sweep.
const shellZ = new THREE.Plane(V(0, 0, -1), 0.12), shellX = new THREE.Plane(V(1, 0, 0), 0.7);
const groupPlane = new THREE.Plane(V(0, 0, -1), 10);       // keep z < 0.33 when active
const pumpPlane = new THREE.Plane(V(0, 0, -1), -0.08);     // pump casing always half-cut (only seen in cutaway)
const boilerPlane = new THREE.Plane(V(0, 0, -1), -0.12);   // boiler always half-cut (only seen in cutaway)

const enamel = new THREE.MeshPhysicalMaterial({ color: 0x1c1c1e, roughness: 0.85 }); // matte black body
const enamelCut = enamel.clone(); Object.assign(enamelCut, { side: THREE.DoubleSide, clippingPlanes: [shellZ, shellX], clipIntersection: true, clipShadows: true });
const clipped = (mat, plane) => { const m = mat.clone(); m.side = THREE.DoubleSide; m.clippingPlanes = [plane]; return m; };

// half cylinder (back half, z<=0) with a flat front "cut face" — for cutaway solids
function halfCyl(r, sideMat, faceMat, name) {
  const g = new THREE.Group(); if (name) g.name = name;
  const geo = new THREE.CylinderGeometry(r, r, 1, 48, 1, false, Math.PI / 2, Math.PI); geo.translate(0, 0.5, 0);
  mesh(geo, sideMat, null, g);
  const face = new THREE.PlaneGeometry(2 * r, 1); face.translate(0, 0.5, 0);
  g.face = mesh(face, faceMat || sideMat, null, g);
  return g;
}

// ---------- textures ----------
const woodTex = canvasTex(1024, 256, (g, w, h) => {
  const r = rng(3); g.fillStyle = '#7a4a2c'; g.fillRect(0, 0, w, h);
  for (let i = 0; i < 260; i++) {
    const y = r() * h, a = r() * 0.25, dark = r() < 0.6;
    g.strokeStyle = dark ? `rgba(60,30,15,${a})` : `rgba(200,140,90,${a * 0.6})`; g.lineWidth = 0.5 + r() * 2.5;
    g.beginPath(); const ph = r() * 6, amp = 1 + r() * 4;
    for (let x = 0; x <= w; x += 16) g.lineTo(x, y + Math.sin(x / 90 + ph) * amp); g.stroke();
  }
}, [3, 1]);
const tileTex = canvasTex(512, 512, (g, w, h) => {
  const r = rng(7); g.fillStyle = '#a99478'; g.fillRect(0, 0, w, h);
  const tw = 128, th = 64;
  for (let row = 0; row < 8; row++) for (let col = -1; col < 5; col++) {
    const x = col * tw + (row % 2 ? tw / 2 : 0), y = row * th, v = 0.92 + r() * 0.08;
    const grd = g.createLinearGradient(x, y, x, y + th);
    grd.addColorStop(0, `rgb(${248 * v | 0},${236 * v | 0},${214 * v | 0})`);
    grd.addColorStop(1, `rgb(${225 * v | 0},${208 * v | 0},${182 * v | 0})`);
    g.fillStyle = grd; g.fillRect(x + 3, y + 3, tw - 6, th - 6);
  }
}, [14, 9]);
const glowTex = canvasTex(128, 128, (g) => {
  const grd = g.createRadialGradient(64, 64, 0, 64, 64, 64);
  grd.addColorStop(0, 'rgba(255,255,255,1)'); grd.addColorStop(0.4, 'rgba(255,255,255,0.35)'); grd.addColorStop(1, 'rgba(255,255,255,0)');
  g.fillStyle = grd; g.fillRect(0, 0, 128, 128);
});
const groundsTex = canvasTex(256, 256, (g, w, h) => {
  const r = rng(11); g.fillStyle = '#4a2d18'; g.fillRect(0, 0, w, h);
  for (let i = 0; i < 4000; i++) { const c = 40 + r() * 60 | 0; g.fillStyle = `rgb(${c + 30},${c},${c * 0.6 | 0})`; g.fillRect(r() * w, r() * h, 2, 2); }
});
const cremaTex = canvasTex(256, 256, (g) => {
  const r = rng(5);
  const grd = g.createRadialGradient(128, 128, 0, 128, 128, 128);
  grd.addColorStop(0, '#e6b26a'); grd.addColorStop(0.55, '#c8853f'); grd.addColorStop(0.9, '#8a4e22'); grd.addColorStop(1, '#5b2f14');
  g.fillStyle = grd; g.fillRect(0, 0, 256, 256);
  for (let i = 0; i < 900; i++) { const a = r() * 6.28, d = Math.sqrt(r()) * 120; g.fillStyle = `rgba(${r() < 0.5 ? '90,45,18' : '245,205,140'},${0.15 + r() * 0.25})`; g.beginPath(); g.arc(128 + Math.cos(a) * d, 128 + Math.sin(a) * d, 1 + r() * 2.5, 0, 6.28); g.fill(); }
});
const screenTex = canvasTex(256, 256, (g) => {
  g.fillStyle = '#d8d8d8'; g.fillRect(0, 0, 256, 256); g.fillStyle = '#555';
  for (let y = 8; y < 256; y += 14) for (let x = 8; x < 256; x += 14) { g.beginPath(); g.arc(x, y, 3, 0, 6.28); g.fill(); }
});
const streamTex = canvasTex(16, 128, (g) => {
  for (let y = 0; y < 128; y++) { const v = 0.9 + 0.1 * Math.sin(y / 128 * Math.PI * 8); g.fillStyle = `rgb(${255 * v | 0},${255 * v | 0},${255 * v | 0})`; g.fillRect(0, y, 16, 1); }
}, [1, 6]);
const gaugeTex = canvasTex(512, 512, (g) => {
  const c = 256, R = 236;
  g.fillStyle = '#f6efe2'; g.beginPath(); g.arc(c, c, R, 0, 6.28); g.fill();
  const ang = (v) => (-135 + 270 * v / 12) * Math.PI / 180;
  const pt = (a, rr) => [c + rr * Math.sin(a), c - rr * Math.cos(a)];
  g.lineWidth = 26; g.strokeStyle = '#d23a22'; g.beginPath();
  g.arc(c, c, R - 36, ang(8) - Math.PI / 2, ang(10) - Math.PI / 2); g.stroke();
  g.strokeStyle = '#2a2420';
  for (let i = 0; i <= 48; i++) {
    const v = i / 4, a = ang(v), major = i % 4 === 0;
    g.lineWidth = major ? 7 : 3; g.beginPath(); g.moveTo(...pt(a, R - 20)); g.lineTo(...pt(a, R - (major ? 62 : 44))); g.stroke();
  }
  g.fillStyle = '#2a2420'; g.font = 'bold 54px Helvetica, Arial'; g.textAlign = 'center'; g.textBaseline = 'middle';
  for (let v = 0; v <= 12; v += 3) g.fillText(String(v), ...pt(ang(v), R - 105));
  g.font = 'bold 40px Helvetica, Arial'; g.fillText('BAR', c, c + 110);
});

// ---------- environment: café counter ----------
const counter = mesh(new THREE.BoxGeometry(6, 0.08, 1.7), new THREE.MeshStandardMaterial({ map: woodTex, roughness: 0.42 }), V(0, -0.04, 0.12), scene, 'counter');
counter.receiveShadow = true;
mesh(new THREE.BoxGeometry(6, 1.2, 0.05), new THREE.MeshStandardMaterial({ color: 0x2d1d14, roughness: 0.7 }), V(0, -0.68, 0.95));
const wall = mesh(new THREE.PlaneGeometry(9, 5), new THREE.MeshStandardMaterial({ map: tileTex, roughness: 0.35 }), V(0, 1.7, -0.73), scene, 'backdrop');
wall.receiveShadow = true;
// shelf with cups and bean jars
const woodMat = new THREE.MeshStandardMaterial({ map: woodTex, roughness: 0.5 });
const shelf = new THREE.Group(); shelf.position.set(0.15, 1.55, -0.58); scene.add(shelf);
mesh(new THREE.BoxGeometry(1.8, 0.045, 0.28), woodMat, V(0, 0, 0), shelf);
const cupProfile = [[0, 0], [0.035, 0], [0.044, 0.008], [0.054, 0.09], [0.057, 0.1], [0.052, 0.1], [0.047, 0.02], [0, 0.015]].map(([x, y]) => new THREE.Vector2(x, y));
const cupGeo = new THREE.LatheGeometry(cupProfile, 48);
const shelfCupMat = [0xf5efe4, 0xd9c2a0, 0x6f8f86].map(c => new THREE.MeshPhysicalMaterial({ color: c, roughness: 0.25, clearcoat: 0.8 }));
[-0.75, -0.6, -0.45].forEach((x, i) => { const m = mesh(cupGeo, shelfCupMat[i], V(x, 0.0225, 0), shelf); m.scale.setScalar(1.3); });
for (const x of [0.25, 0.55]) {
  mesh(new THREE.CylinderGeometry(0.09, 0.09, 0.26, 32), M.glass, V(x, 0.155, 0), shelf);
  mesh(new THREE.CylinderGeometry(0.083, 0.083, 0.18, 32), new THREE.MeshStandardMaterial({ map: groundsTex, color: 0x6b4022, roughness: 0.8 }), V(x, 0.115, 0), shelf);
  mesh(new THREE.CylinderGeometry(0.094, 0.094, 0.03, 32), woodMat, V(x, 0.3, 0), shelf);
}
// plant
const plant = new THREE.Group(); plant.position.set(-0.95, 0, -0.38); scene.add(plant);
mesh(new THREE.CylinderGeometry(0.13, 0.1, 0.24, 32), new THREE.MeshStandardMaterial({ color: 0xb4623a, roughness: 0.8 }), V(0, 0.12, 0), plant);
{ const r = rng(2), leaf = new THREE.MeshStandardMaterial({ color: 0x3f6e3a, roughness: 0.6 });
  for (let i = 0; i < 14; i++) { const a = r() * 6.28, d = r() * 0.12; const m = mesh(new THREE.SphereGeometry(0.08, 16, 12), leaf, V(Math.cos(a) * d, 0.3 + r() * 0.3, Math.sin(a) * d), plant); m.scale.set(0.6, 1.4, 0.35); m.rotation.set(r() - 0.5, a, r() - 0.5); } }
// coffee bag
const bag = mesh(new RoundedBoxGeometry(0.22, 0.34, 0.12, 3, 0.02), new THREE.MeshStandardMaterial({ color: 0xb08a5c, roughness: 0.9 }), V(0.88, 0.17, -0.42), scene, 'coffeeBag');
bag.rotation.y = -0.4;
// pendant lamp (practical light)
const lamp = new THREE.Group(); lamp.position.set(-0.75, 1.95, 0.1); scene.add(lamp);
mesh(new THREE.CylinderGeometry(0.004, 0.004, 1.2), M.black, V(0, 0.75, 0), lamp);
mesh(new THREE.ConeGeometry(0.16, 0.16, 40, 1, true), new THREE.MeshStandardMaterial({ color: 0x2f4a3c, roughness: 0.4, metalness: 0.4, side: THREE.DoubleSide }), V(0, 0.08, 0), lamp);
mesh(new THREE.SphereGeometry(0.045, 20, 16), new THREE.MeshStandardMaterial({ emissive: 0xffd9a0, emissiveIntensity: 4, color: 0xffffff }), V(0, 0.0, 0), lamp);
const lampLight = new THREE.PointLight(0xffc483, 2.5, 4, 2); lamp.add(lampLight);

// ---------- lights ----------
scene.add(new THREE.HemisphereLight(0xffe0bd, 0x3a2416, 0.45));
const key = new THREE.SpotLight(0xffd8ac, 45, 0, Math.PI / 6, 0.7, 2);
key.position.set(-1.7, 2.7, 2.3); key.target.position.set(0, 0.5, 0.1); key.castShadow = true;
key.shadow.mapSize.set(2048, 2048); key.shadow.bias = -0.0004; key.shadow.normalBias = 0.012; key.shadow.camera.near = 1; key.shadow.camera.far = 7; key.shadow.radius = 4;
scene.add(key, key.target);
const rim = new THREE.SpotLight(0xffe6c8, 55, 0, Math.PI / 6, 0.6, 2);
rim.position.set(1.9, 2.1, -1.5); rim.target.position.set(0, 0.6, 0); scene.add(rim, rim.target);
const wash = new THREE.SpotLight(0xffb070, 22, 0, Math.PI / 4, 1, 2);
wash.position.set(0.6, 2.8, 0.6); wash.target.position.set(0, 1.3, -0.73); scene.add(wash, wash.target);
const fill = new THREE.DirectionalLight(0xffe9d2, 0.6); fill.position.set(1.5, 1, 3); scene.add(fill);
const insideLight = new THREE.PointLight(0xffd2a0, 0, 1.4, 2); insideLight.position.set(0, 0.6, 0.15); scene.add(insideLight);

// ---------- the espresso machine (every part is a named object) ----------
const machine = new THREE.Group(); machine.name = 'espressoMachine'; scene.add(machine);
mesh(new RoundedBoxGeometry(1.04, 0.12, 0.86, 4, 0.02), M.brushed, V(0, 0.06, 0.03), machine, 'dripTray');
mesh(new THREE.BoxGeometry(0.5, 0.006, 0.24), new THREE.MeshStandardMaterial({ color: 0x777777, metalness: 1, roughness: 0.25 }), V(0, 0.123, 0.33), machine, 'dripGrate');
mesh(new RoundedBoxGeometry(1, 0.74, 0.6, 4, 0.03), enamelCut, V(0, 0.494, -0.1), machine, 'bodyLower');
mesh(new RoundedBoxGeometry(1.02, 0.3, 0.86, 4, 0.03), enamel, V(0, 1.0, 0.03), machine, 'bodyUpper');
mesh(new THREE.BoxGeometry(0.96, 0.012, 0.8), M.brushed, V(0, 1.156, 0.03), machine, 'cupWarmer');
mesh(new THREE.BoxGeometry(1.0, 0.022, 0.02), M.chrome, V(0, 0.862, 0.455), machine, 'trim');
mesh(new THREE.PlaneGeometry(0.96, 0.72), new THREE.MeshStandardMaterial({ color: 0x3a3330, metalness: 0.6, roughness: 0.5 }), V(0, 0.49, -0.385), machine, 'interiorWall');
for (const [x, z] of [[-0.45, -0.35], [0.45, -0.35], [-0.45, 0.4], [0.45, 0.4]]) mesh(new THREE.CylinderGeometry(0.03, 0.035, 0.02), M.black, V(x, -0.01 + 0.01, z), machine);
shadowy(machine);
machine.getObjectByName('bodyLower').receiveShadow = false; // cut-open shell: no self-shadow acne inside

// water tank
const waterTank = new THREE.Group(); waterTank.name = 'waterTank'; waterTank.position.set(-0.35, 0.14, -0.15); machine.add(waterTank);
mesh(new THREE.BoxGeometry(0.2, 0.62, 0.4), M.glass, V(0, 0.31, 0), waterTank).renderOrder = 2;
const tankWater = mesh(new THREE.BoxGeometry(0.186, 1, 0.386), Object.assign(M.water.clone(), { color: new THREE.Color(0x2f86e0), emissive: new THREE.Color(0x0b4fb0) }), null, waterTank, 'tankWater');
tankWater.geometry.translate(0, 0.5, 0);
mesh(new THREE.BoxGeometry(0.21, 0.03, 0.41), M.black, V(0, 0.635, 0), waterTank);

// pump (half-cut casing, oscillating piston ring)
const pump = new THREE.Group(); pump.name = 'pump'; machine.add(pump);
const pumpCase = mesh(new THREE.CylinderGeometry(0.065, 0.065, 0.2, 40), clipped(M.brass, pumpPlane), V(-0.08, 0.26, -0.08), pump);
pumpCase.rotation.z = Math.PI / 2;
const motor = mesh(new THREE.CylinderGeometry(0.06, 0.06, 0.14, 32), M.black, V(-0.08, 0.26, -0.24), pump); motor.rotation.x = Math.PI / 2;
const piston = mesh(new THREE.TorusGeometry(0.045, 0.012, 12, 32), M.chrome, V(-0.08, 0.26, -0.08), pump, 'pumpPiston');
piston.rotation.y = Math.PI / 2;

// boiler (half-cut copper shell, water, glowing heating coil)
const boiler = new THREE.Group(); boiler.name = 'boiler'; boiler.position.set(0.24, 0.39, -0.12); machine.add(boiler);
const boilerMat = clipped(M.copper, boilerPlane); boilerMat.emissive = new THREE.Color(0xff4810);
mesh(new THREE.CylinderGeometry(0.14, 0.14, 0.44, 48), boilerMat, V(0, 0.22, 0), boiler);
const boilerWaterMat = Object.assign(M.water.clone(), { color: new THREE.Color(0x3d8fd8), opacity: 0.9 });
const boilerWater = halfCyl(0.132, boilerWaterMat, boilerWaterMat, 'boilerWater'); boilerWater.position.y = 0.005; boiler.add(boilerWater);
const coilMat = new THREE.MeshStandardMaterial({ color: 0x553322, emissive: 0xff3a0a, emissiveIntensity: 0, roughness: 0.4, metalness: 0.5 });
{ const pts = []; for (let i = 0; i <= 200; i++) { const a = i / 200 * Math.PI * 2 * 4.5; pts.push(V(Math.cos(a) * 0.085, 0.05 + i / 200 * 0.25, Math.sin(a) * 0.085 - 0.02)); }
  mesh(new THREE.TubeGeometry(new THREE.CatmullRomCurve3(pts), 400, 0.011, 10), coilMat, null, boiler, 'heatingCoil'); }
mesh(new THREE.CylinderGeometry(0.02, 0.02, 0.06), M.copper, V(0, 0.47, 0), boiler);
const boilerGlow = new THREE.Sprite(new THREE.SpriteMaterial({ map: glowTex, color: 0xff6a20, transparent: true, opacity: 0, blending: THREE.AdditiveBlending, depthWrite: false }));
boilerGlow.position.set(0, 0.22, -0.2); boilerGlow.scale.set(0.8, 0.9, 1); boiler.add(boilerGlow);
const boilerLight = new THREE.PointLight(0xff6a2a, 0, 0.8, 2); boilerLight.position.set(0, 0.22, 0.2); boiler.add(boilerLight);

// glass pipes with water beads inside
const curveA = new THREE.CatmullRomCurve3([V(-0.33, 0.22, -0.12), V(-0.25, 0.23, -0.12), V(-0.2, 0.25, -0.09), V(-0.17, 0.26, -0.08), V(-0.08, 0.26, -0.08), V(0.0, 0.26, -0.08)]);
const curveB = new THREE.CatmullRomCurve3([V(0.0, 0.26, -0.08), V(0.08, 0.26, -0.08), V(0.14, 0.3, -0.11), V(0.2, 0.36, -0.12), V(0.22, 0.46, -0.12)]);
mesh(new THREE.TubeGeometry(new THREE.CatmullRomCurve3(curveA.points.slice(1, 4)), 40, 0.017, 12), M.glass, null, machine, 'pipeTankToPump').renderOrder = 3;
mesh(new THREE.TubeGeometry(new THREE.CatmullRomCurve3(curveB.points.slice(0, 4)), 60, 0.017, 12), M.glass, null, machine, 'pipePumpToBoiler').renderOrder = 3;

// pressure gauge
const pressureGauge = new THREE.Group(); pressureGauge.name = 'pressureGauge'; pressureGauge.position.set(0.3, 1.0, 0.46); machine.add(pressureGauge);
mesh(new THREE.CylinderGeometry(0.1, 0.1, 0.03, 48), M.chrome, null, pressureGauge).rotation.x = Math.PI / 2;
mesh(new THREE.CircleGeometry(0.087, 64), new THREE.MeshStandardMaterial({ map: gaugeTex, roughness: 0.4 }), V(0, 0, 0.0155), pressureGauge);
const needle = new THREE.Group(); needle.position.z = 0.018; pressureGauge.add(needle);
mesh(new THREE.BoxGeometry(0.006, 0.08, 0.002), new THREE.MeshStandardMaterial({ color: 0xc8231a, roughness: 0.4 }), V(0, 0.03, 0), needle, 'needle');
mesh(new THREE.SphereGeometry(0.009, 16, 12), M.chrome, V(0, 0, 0.002), pressureGauge);

// brew button
const brewButton = new THREE.Group(); brewButton.name = 'brewButton'; brewButton.position.set(-0.3, 1.0, 0.46); machine.add(brewButton);
mesh(new THREE.TorusGeometry(0.046, 0.01, 12, 40), M.chrome, null, brewButton);
const buttonMat = new THREE.MeshStandardMaterial({ color: 0xf2efe8, emissive: 0xffa040, emissiveIntensity: 0, roughness: 0.3 });
const buttonCap = mesh(new THREE.CylinderGeometry(0.036, 0.036, 0.03, 40), buttonMat, V(0, 0, 0.012), brewButton);
buttonCap.rotation.x = Math.PI / 2;
const brewLabel = canvasTex(256, 64, (g) => { g.fillStyle = '#f3e6d0'; g.font = 'bold 44px Helvetica, Arial'; g.textAlign = 'center'; g.fillText('BREW', 128, 48); });
mesh(new THREE.PlaneGeometry(0.1, 0.025), new THREE.MeshBasicMaterial({ map: brewLabel, transparent: true }), V(0, -0.075, 0.001), brewButton);

// group head (half-cut during the puck beats)
const groupHead = new THREE.Group(); groupHead.name = 'groupHead'; machine.add(groupHead);
mesh(new THREE.CylinderGeometry(0.1, 0.095, 0.09, 48), clipped(M.chrome, groupPlane), V(0, 0.805, 0.33), groupHead);
mesh(new THREE.CircleGeometry(0.086, 48), clipped(new THREE.MeshStandardMaterial({ map: screenTex, metalness: 0.9, roughness: 0.3 }), groupPlane), V(0, 0.762, 0.33), groupHead, 'showerScreen').rotation.x = Math.PI / 2;
const groupWater = halfCyl(0.085, M.water); groupWater.position.set(0, 0.765, 0.33); groupWater.scale.y = 0.07; groupWater.visible = false; groupHead.add(groupWater);

// portafilter: basket, handle, coffee puck, two spouts
const portafilter = new THREE.Group(); portafilter.name = 'portafilter'; machine.add(portafilter);
const basketMat = clipped(M.chrome, groupPlane);
mesh(new THREE.CylinderGeometry(0.09, 0.082, 0.11, 48, 1, true), basketMat, V(0, 0.695, 0.33), portafilter, 'basket');
mesh(new THREE.CircleGeometry(0.082, 48), basketMat, V(0, 0.641, 0.33), portafilter).rotation.x = -Math.PI / 2;
mesh(new THREE.TorusGeometry(0.092, 0.008, 10, 48), basketMat, V(0, 0.75, 0.33), portafilter).rotation.x = Math.PI / 2;
{ const dir = V(-0.62, -0.16, 0.77).normalize(), q = new THREE.Quaternion().setFromUnitVectors(V(0, 1, 0), dir);
  const neck = mesh(new THREE.CylinderGeometry(0.014, 0.016, 0.07), M.chrome, V(0, 0.695, 0.33).addScaledVector(dir, 0.115), portafilter); neck.quaternion.copy(q);
  const handle = mesh(new THREE.CylinderGeometry(0.024, 0.018, 0.2), M.black, V(0, 0.695, 0.33).addScaledVector(dir, 0.25), portafilter, 'handle'); handle.quaternion.copy(q); }
mesh(new THREE.CylinderGeometry(0.026, 0.02, 0.03, 24), M.chrome, V(0, 0.625, 0.33), portafilter, 'spoutBlock');
const spoutTips = [];
for (const [s, name] of [[-1, 'spoutLeft'], [1, 'spoutRight']]) {
  const a = V(0.012 * s, 0.615, 0.33), b = V(0.04 * s, 0.585, 0.33), d = b.clone().sub(a);
  const sp = mesh(new THREE.CylinderGeometry(0.008, 0.006, d.length() + 0.01, 16), M.chrome, a.clone().add(b).multiplyScalar(0.5), portafilter, name);
  sp.quaternion.setFromUnitVectors(V(0, 1, 0), d.normalize()); spoutTips.push(b.clone().add(V(0, -0.006, 0)));
}
const puckFaceTex = canvasTex(256, 128, () => {});
const coffeePuck = halfCyl(0.08, new THREE.MeshStandardMaterial({ map: groundsTex, roughness: 0.9 }), new THREE.MeshStandardMaterial({ map: puckFaceTex, roughness: 0.8 }), 'coffeePuck');
coffeePuck.position.set(0, 0.655, 0.33); coffeePuck.scale.y = 0.045; portafilter.add(coffeePuck);
const basketWater = halfCyl(0.084, M.water); basketWater.position.set(0, 0.7, 0.33); portafilter.add(basketWater);

// cup on saucer with coffee + crema surface
const cup = new THREE.Group(); cup.name = 'cup'; cup.position.set(0, 0.128, 0.33); machine.add(cup);
mesh(new THREE.CylinderGeometry(0.085, 0.07, 0.008, 48), M.ceramic, V(0, -0.004, 0), cup, 'saucer');
mesh(cupGeo, M.ceramic, null, cup, 'cupBody');
const cupHandle = mesh(new THREE.TorusGeometry(0.022, 0.007, 12, 24, Math.PI * 1.3), M.ceramic, V(0.062, 0.058, 0), cup); cupHandle.rotation.z = -Math.PI * 0.65;
const coffeeMat = new THREE.MeshStandardMaterial({ color: 0x2b150a, roughness: 0.2 });
const cremaMat = new THREE.MeshStandardMaterial({ map: cremaTex, roughness: 0.45, transparent: true, opacity: 0 });
const coffeeSurf = mesh(new THREE.CircleGeometry(1, 48), coffeeMat, null, cup, 'coffee'); coffeeSurf.rotation.x = -Math.PI / 2;
const cremaSurf = mesh(new THREE.CircleGeometry(1, 48), cremaMat, null, cup, 'crema'); cremaSurf.rotation.x = -Math.PI / 2;
shadowy(cup);

// coffee streams from the two spouts
const streamMat = new THREE.MeshStandardMaterial({ map: streamTex, color: 0xc98a3c, emissive: 0x3a1a08, roughness: 0.25, transparent: true });
const streamGeo = new THREE.CylinderGeometry(1, 1, 1, 12, 1, true); streamGeo.translate(0, -0.5, 0);
const streams = spoutTips.map((p, i) => mesh(streamGeo, streamMat, p, machine, i ? 'streamRight' : 'streamLeft'));

// finger for the button press
const finger = new THREE.Group(); finger.name = 'finger'; scene.add(finger);
mesh(new THREE.CapsuleGeometry(0.03, 0.15, 8, 16), M.skin, V(0, 0.105, 0), finger);
mesh(new THREE.SphereGeometry(0.075, 24, 16), M.skin, V(0, 0.27, 0), finger).scale.set(1.1, 1.3, 0.7);
shadowy(finger);

// particles
const _m = new THREE.Matrix4(), _q = new THREE.Quaternion(), _s = new THREE.Vector3();
class Dots {
  constructor(max, mat) { this.m = new THREE.InstancedMesh(new THREE.SphereGeometry(1, 12, 8), mat, max); this.m.frustumCulled = false; this.max = max; scene.add(this.m); }
  begin() { this.n = 0; }
  add(p, s, sy = s) { if (this.n < this.max && s > 0) { _m.compose(p, _q, _s.set(s, sy, s)); this.m.setMatrixAt(this.n++, _m); } }
  end() { this.m.count = this.n; this.m.instanceMatrix.needsUpdate = true; }
}
const waterDots = new Dots(600, new THREE.MeshStandardMaterial({ color: 0x7cc8ff, emissive: 0x2f8cff, emissiveIntensity: 0.9, roughness: 0.1 }));
const bubbleDots = new Dots(80, new THREE.MeshStandardMaterial({ color: 0xffffff, emissive: 0xffd0a0, emissiveIntensity: 0.4, transparent: true, opacity: 0.8 }));
const coffeeDots = new Dots(80, new THREE.MeshStandardMaterial({ color: 0x3a1c0c, roughness: 0.2 }));
const steam = Array.from({ length: 16 }, () => { const s = new THREE.Sprite(new THREE.SpriteMaterial({ map: glowTex, color: 0xfff4e6, transparent: true, opacity: 0, depthWrite: false })); scene.add(s); return s; });

// water beads flowing along a curve; the water front advances from t0
function flow(curve, t, t0, t1, n = 34, speed = 0.7, size = 0.011) {
  if (t < t0 || t > t1) return;
  const front = (t - t0) * speed * 1.4, fade = 1 - ss(t1 - 0.25, t1, t);
  for (let i = 0; i < n; i++) {
    const u = frac(i / n + (t - t0) * speed);
    if (u > front) continue;
    waterDots.add(curve.getPointAt(u), size * fade * (0.75 + 0.25 * Math.sin(i * 2.1)));
  }
}

// ---------- camera: one shot per narration line (cuts / continuous moves) ----------
const easeIO = (u) => u * u * (3 - 2 * u), easeOut = (u) => 1 - (1 - u) ** 3, easeOut4 = (u) => 1 - (1 - u) ** 4, lin = (u) => u;
const SHOTS = [ // [t0, t1, posFrom, posTo, lookFrom, lookTo, ease]
  [0, 3.932, V(1.25, 1.15, 4.0), V(0.55, 1.02, 2.55), V(0, 0.62, 0.05), V(-0.12, 0.8, 0.25), easeIO],         // hook: hero push-in to the button
  [3.932, 6.235, V(-0.5, 0.42, 1.8), V(-0.3, 0.42, 1.62), V(-0.2, 0.46, -0.1), V(-0.1, 0.46, -0.1), lin],   // pump: cutaway
  [6.235, 9.593, V(-0.3, 0.42, 1.62), V(0.42, 0.55, 1.5), V(-0.1, 0.46, -0.1), V(0.16, 0.56, -0.12), easeOut], // boiler: follow the water
  [9.593, 13.79, V(0.55, 1.06, 1.25), V(0.36, 1.01, 0.88), V(0.3, 1.0, 0.46), V(0.3, 1.0, 0.46), easeIO],     // pressure: gauge
  [13.79, 17.025, V(0.4, 0.82, 1.4), V(0.3, 0.78, 1.18), V(0, 0.73, 0.31), V(0, 0.73, 0.31), lin],            // puck: cutaway
  [17.025, 19.764, V(0.3, 0.78, 1.18), V(0.22, 0.74, 1.05), V(0, 0.73, 0.31), V(0, 0.71, 0.31), easeOut],     // extract
  [19.764, 22.949, V(0.11, 0.6, 0.53), V(0.07, 0.53, 0.5), V(0, 0.18, 0.33), V(0, 0.19, 0.33), easeIO],       // crema: into the cup
  [22.949, 25.36, V(0.06, 0.44, 1.12), V(0.04, 0.42, 1.02), V(0, 0.38, 0.33), V(0, 0.38, 0.33), easeIO],      // pour: two streams
  [25.36, 28.276, V(0.08, 0.38, 1.0), V(1.3, 0.8, 3.6), V(0, 0.36, 0.33), V(0.02, 0.52, 0.1), easeOut4],      // end: pull back to hero
];
function cameraAt(t) {
  const s = SHOTS.find(s => t < s[1]) || SHOTS[SHOTS.length - 1];
  const u = s[6](clamp((t - s[0]) / (s[1] - s[0])));
  camera.position.lerpVectors(s[2], s[3], u);
  camera.lookAt(new THREE.Vector3().lerpVectors(s[4], s[5], u));
}

// ---------- puck cut-face (shows the water front moving through the coffee) ----------
function drawPuckFace(wet, t) {
  const g = puckFaceTex.userData.g, w = 256, h = 128;
  g.drawImage(groundsTex.image, 0, 0, w, h);
  if (wet > 0) {
    const y = wet * h, grd = g.createLinearGradient(0, 0, 0, y);
    grd.addColorStop(0, 'rgba(25,12,6,0.85)'); grd.addColorStop(1, 'rgba(40,20,10,0.75)');
    g.fillStyle = grd; g.fillRect(0, 0, w, y);
    g.fillStyle = 'rgba(120,200,255,0.9)';
    for (let i = 0; i < 40; i++) {                       // water threads squeezing down to the front
      const x = (i * 37.3) % w, py = frac(i * 0.618 + t * 1.3) * y;
      g.fillRect(x, py, 3, 10);
    }
    g.fillStyle = 'rgba(120,200,255,0.55)'; g.fillRect(0, y - 4, w, 4);
  }
  puckFaceTex.needsUpdate = true;
}

// ---------- overlay: punchy kinetic labels ----------
const overlay = document.getElementById('overlay').getContext('2d');
const gaugeValue = (t) => { const u = clamp((t - 9.9) / 1.3); const back = 1 + 2.2 * (u - 1) ** 3 + 1.2 * (u - 1) ** 2; return 9 * back * (1 - ss(25.4, 25.9, t)); };
const LABELS = [ // [t0, t1, big(t), small]
  [4.3, 6.1, () => 'PUMP', 'pulls cold water'],
  [6.7, 9.45, () => '93°C', 'boiler'],
  [10.0, 13.6, (t) => `${Math.round(gaugeValue(t))} BAR`, '9× the air around you'],
  [14.1, 16.85, () => 'PUCK', 'tightly packed coffee'],
  [17.3, 19.6, (t) => `${Math.round(25 * clamp((t - 17.3) / 2.1))} s`, 'extraction'],
  [20.1, 22.8, () => 'CREMA', 'oils + sugars'],
];
function drawOverlay(t) {
  overlay.clearRect(0, 0, W, H);
  for (const [t0, t1, big, small] of LABELS) {
    if (t < t0 || t > t1) continue;
    const a = ss(t0, t0 + 0.2, t) * (1 - ss(t1 - 0.2, t1, t)), u = clamp((t - t0) / 0.35);
    const pop = 0.7 + 0.3 * (1 + 2.5 * (u - 1) ** 3 + 1.5 * (u - 1) ** 2);
    overlay.save(); overlay.globalAlpha = a; overlay.translate(W / 2, 330); overlay.scale(pop, pop);
    overlay.textAlign = 'center'; overlay.textBaseline = 'alphabetic';
    overlay.shadowColor = 'rgba(30,12,4,0.65)'; overlay.shadowBlur = 30; overlay.shadowOffsetY = 6;
    overlay.font = "800 160px 'Avenir Next', 'Helvetica Neue', Arial"; overlay.fillStyle = '#fff6e8';
    overlay.fillText(big(t), 0, 0);
    overlay.font = "600 50px 'Avenir Next', 'Helvetica Neue', Arial"; overlay.fillStyle = '#ffc982';
    overlay.fillText(small.toUpperCase(), 0, 75);
    overlay.restore();
  }
}

// ---------- the timeline ----------
const buttonFront = V(-0.3, 1.0, 0.49), fingerFrom = V(-0.26, 1.2, 1.25);
function update(t) {
  cameraAt(t);

  // hook: finger presses the brew button
  const reach = ss(0.5, 1.5, t) * (1 - ss(2.7, 3.6, t)), press = ss(1.5, 1.7, t) * (1 - ss(2.55, 2.75, t));
  const dir = buttonFront.clone().sub(fingerFrom).normalize();
  const tip = fingerFrom.clone().lerp(buttonFront, reach).addScaledVector(dir, press * 0.012);
  finger.visible = reach > 0.001;
  finger.position.copy(tip); finger.quaternion.setFromUnitVectors(V(0, 1, 0), dir.clone().negate());
  buttonCap.position.z = 0.012 - press * 0.012;
  buttonMat.emissiveIntensity = 2.2 * ss(1.6, 1.8, t) * (1 - ss(25.6, 26.4, t));

  // cutaway of the body (pump → boiler), wipes left→right then closes
  const cut = ss(3.95, 4.5, t) * (1 - ss(9.62, 10.1, t));
  shellX.constant = -lerp(-0.7, 0.7, cut);
  insideLight.intensity = 0.9 * cut;
  const groupCut = t >= 13.79 && t < 19.764;
  groupPlane.constant = groupCut ? 0.33 : 10;

  // pump + tank
  const pumping = ss(4.0, 4.3, t) * (1 - ss(9.5, 9.9, t));
  piston.position.x = -0.08 + Math.sin(t * 28) * 0.05 * pumping;
  tankWater.scale.y = 0.58 * lerp(0.85, 0.66, ss(4.1, 9.6, t));

  // boiler heat
  const heat = ss(6.6, 7.6, t) * (1 - ss(9.7, 10.2, t));
  boilerMat.emissiveIntensity = 0.45 * heat;
  coilMat.emissiveIntensity = 3.5 * heat;
  boilerWaterMat.emissive.setRGB(lerp(0.11, 0.9, heat), lerp(0.44, 0.35, heat), lerp(0.84, 0.15, heat));
  boilerWaterMat.emissiveIntensity = lerp(0.55, 0.25, heat);
  boilerGlow.material.opacity = 0.9 * heat * (0.9 + 0.1 * Math.sin(t * 9));
  boilerLight.intensity = 0.6 * heat;
  boilerWater.scale.y = lerp(0.22, 0.4, ss(6.5, 9.3, t));

  // pressure gauge
  needle.rotation.z = -(-135 + 270 * gaugeValue(t) / 12) * Math.PI / 180;

  // puck: water slams in, then percolates
  groupWater.visible = groupCut && t < 17.4;
  const layer = 0.045 * ss(14.0, 14.7, t) * (1 - ss(17.3, 19.5, t)) + 0.006 * ss(17.3, 19.5, t) * (1 - ss(19.6, 19.76, t));
  basketWater.visible = groupCut && layer > 0.001; basketWater.scale.y = Math.max(layer, 0.001);
  const wet = 0.35 * ss(14.4, 16.9, t) + 0.65 * ss(17.2, 19.4, t);
  drawPuckFace(wet, t);

  // particles
  waterDots.begin(); bubbleDots.begin(); coffeeDots.begin();
  flow(curveA, t, 4.05, 9.62);
  flow(curveB, t, 6.3, 9.62, 30, 0.75);
  if (heat > 0.3) for (let i = 0; i < 26; i++) {           // boiling bubbles
    const u = frac(i * 0.37 + t * (0.5 + (i % 5) * 0.12)), a = i * 2.4;
    bubbleDots.add(V(0.24 + Math.cos(a) * 0.08 * (i % 3 + 1) / 3, 0.42 + u * boilerWater.scale.y, -0.12 - Math.abs(Math.sin(a)) * 0.05), 0.007 * heat * (1 - u * 0.5));
  }
  if (groupCut && t < 17.4) {                               // shower-screen jets hitting the puck
    const jets = ss(13.95, 14.1, t) * (1 - ss(16.9, 17.4, t)), top = 0.7 + layer;
    for (let i = 0; i < 70; i++) {
      const x = -0.07 + (i % 10) * 0.0155, z = 0.33 - 0.01 - Math.floor(i / 10) * 0.01;
      const u = frac(i * 0.173 + t * 3.2), y = lerp(0.758, top, u);
      waterDots.add(V(x, y, z), 0.0035 * jets, 0.008 * jets);
    }
    if (t < 14.8) for (let i = 0; i < 24; i++) {          // splash on impact
      const k = (t - 14.0) / 0.8, a = i / 24 * Math.PI - Math.PI, sp = 0.05 + (i % 4) * 0.015;
      if (k > 0) waterDots.add(V(Math.cos(a) * sp * k, 0.705 + 0.06 * Math.sin(Math.PI * k) * (1 + (i % 3) * 0.3), 0.33 + Math.sin(a) * 0.02), 0.004 * (1 - k));
    }
  }
  if (t > 18.3 && t < 20.2) for (let i = 0; i < 14; i++) {  // first coffee beads under the basket and spouts
    if (i < 6) { const sp = spoutTips[i % 2]; coffeeDots.add(V(sp.x, sp.y - frac(i * 0.33 + t * 1.2) * 0.12, sp.z), 0.004 * ss(18.8, 19.1, t)); }
  }
  waterDots.end(); bubbleDots.end(); coffeeDots.end();

  // streams + cup filling
  const fill = clamp((t - 20.0) / 5.3) ** 0.8;
  const level = 0.02 + 0.07 * fill;
  const inner = 0.047 + (level - 0.02) / 0.08 * 0.005;
  coffeeSurf.visible = cremaSurf.visible = fill > 0;
  coffeeSurf.position.y = level; cremaSurf.position.y = level + 0.0005;
  coffeeSurf.scale.setScalar(inner); cremaSurf.scale.setScalar(inner);
  cremaMat.opacity = ss(20.1, 20.9, t);
  const flowOn = ss(19.9, 20.2, t) * (1 - ss(25.35, 25.75, t));
  const surfaceY = cup.position.y + level;
  streams.forEach((s, i) => {
    const full = spoutTips[i].y - surfaceY, len = Math.min(full, Math.max(0, (t - 19.9) * 2.5));
    s.visible = flowOn > 0.01 && len > 0;
    s.scale.set(0.0034 * flowOn, len, 0.0034 * flowOn);
  });
  streamTex.offset.y = t * 2.5;
  streamMat.color.set(0xd2954a).lerp(new THREE.Color(0x5a2a10), ss(21.8, 24.0, t));

  // steam over the finished cup
  steam.forEach((s, i) => {
    // soft steam plume during the last line ('And that's your shot of espresso', 25.485 s →)
    const u = frac(i / steam.length + t * 0.3), on = ss(25.485, 26.0, t);
    s.position.set(Math.sin(i * 1.7 + t * 1.3 + u * 3) * 0.03 * (0.4 + u), 0.24 + u * 0.36, 0.33 + Math.cos(i * 2.3 + t) * 0.02);
    s.scale.setScalar(0.05 + u * 0.16); s.material.opacity = 0.32 * on * Math.sin(Math.PI * u) ** 1.5;
  });
}

export function renderAt(t) { update(t); renderer.render(scene, camera); drawOverlay(t); }
window.renderAt = renderAt;
window.parts = ['waterTank', 'pump', 'boiler', 'pressureGauge', 'groupHead', 'portafilter', 'coffeePuck', 'spoutLeft', 'spoutRight', 'cup', 'brewButton'].map(n => [n, !!scene.getObjectByName(n)]);

// ---------- preview / playback ----------
if (new URLSearchParams(location.search).has('render')) document.body.classList.add('render');
else {
  const stage = document.getElementById('stage');
  const fit = () => { stage.style.transform = `scale(${innerHeight / H})`; }; fit(); addEventListener('resize', fit);
  let start = null; const vo = document.getElementById('vo');
  document.getElementById('play').onclick = () => { vo.currentTime = 0; vo.play(); start = performance.now(); };
  const loop = () => {
    const t = start === null ? 0 : (performance.now() - start) / 1000;
    renderAt(Math.min(t, DURATION)); requestAnimationFrame(loop);
  };
  loop();
}
window.ready = true;

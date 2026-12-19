// "Inside an espresso machine" — 1080x1920, 30 fps, 30.276 s (narration 27.276 s + 1 s + 2 s silent hold on the final shot).
// Everything is a pure function of time t (seconds): renderAt(t) draws that frame.
import * as THREE from 'three';
import { RoundedBoxGeometry } from 'three/addons/geometries/RoundedBoxGeometry.js';
import { RoomEnvironment } from 'three/addons/environments/RoomEnvironment.js';

export const WIDTH = 1080, HEIGHT = 1920, FPS = 30, DURATION = 30.276;
const FINAL_MOVE_END = 28.276; // final shot's camera move ends here, then the shot holds still until DURATION

// ---------- helpers ----------
const clamp = (x, a = 0, b = 1) => Math.min(b, Math.max(a, x));
const ramp = (t, a, b) => clamp((t - a) / (b - a));
const ease = x => x * x * (3 - 2 * x);
const smooth = (t, a, b) => ease(ramp(t, a, b));
const backOut = x => { const c = 1.7; return x <= 0 ? 0 : 1 + (c + 1) * Math.pow(x - 1, 3) + c * Math.pow(x - 1, 2); };
const hash = i => { const s = Math.sin(i * 127.1 + 311.7) * 43758.5453; return s - Math.floor(s); };
const frac = x => x - Math.floor(x);
const V = (x, y, z) => new THREE.Vector3(x, y, z);

// ---------- renderer / scene ----------
const canvas = document.getElementById('c');
const renderer = new THREE.WebGLRenderer({ canvas, antialias: true, preserveDrawingBuffer: true });
renderer.setPixelRatio(1);
renderer.setSize(WIDTH, HEIGHT, false);
renderer.outputColorSpace = THREE.SRGBColorSpace;
renderer.toneMapping = THREE.ACESFilmicToneMapping;
renderer.toneMappingExposure = 1.05;
renderer.shadowMap.enabled = true;
renderer.shadowMap.type = THREE.PCFSoftShadowMap;
renderer.localClippingEnabled = true;

const scene = new THREE.Scene();
scene.background = new THREE.Color('#2a1a12');
const pmrem = new THREE.PMREMGenerator(renderer);
scene.environment = pmrem.fromScene(new RoomEnvironment(), 0.04).texture;
scene.environmentIntensity = 0.55;

const camera = new THREE.PerspectiveCamera(40, WIDTH / HEIGHT, 0.05, 100);

// ---------- canvas textures ----------
function canvasTex(w, h, draw, repeat) {
  const c = document.createElement('canvas'); c.width = w; c.height = h;
  draw(c.getContext('2d'), w, h);
  const t = new THREE.CanvasTexture(c);
  t.colorSpace = THREE.SRGBColorSpace; t.anisotropy = 8;
  if (repeat) { t.wrapS = t.wrapT = THREE.RepeatWrapping; t.repeat.set(...repeat); }
  return t;
}
const woodTex = canvasTex(1024, 512, (g, w, h) => {
  g.fillStyle = '#8a5634'; g.fillRect(0, 0, w, h);
  for (let i = 0; i < 260; i++) {
    const y = hash(i) * h, a = 0.05 + hash(i + 9) * 0.12;
    g.strokeStyle = hash(i + 3) > 0.5 ? `rgba(60,30,15,${a})` : `rgba(200,140,90,${a})`;
    g.lineWidth = 1 + hash(i + 5) * 4;
    g.beginPath(); g.moveTo(0, y);
    for (let x = 0; x <= w; x += 64) g.lineTo(x, y + Math.sin(x * 0.01 + i) * 6);
    g.stroke();
  }
}, [2, 1]);
const tileTex = canvasTex(512, 512, (g, w, h) => {
  g.fillStyle = '#d9cbb4'; g.fillRect(0, 0, w, h);
  const tw = 128, th = 64;
  for (let r = 0; r < h / th; r++) for (let c = -1; c < w / tw + 1; c++) {
    const x = c * tw + (r % 2) * tw / 2, y = r * th, k = hash(r * 17 + c);
    g.fillStyle = `rgb(${236 - k * 14},${226 - k * 14},${206 - k * 16})`;
    g.fillRect(x + 3, y + 3, tw - 6, th - 6);
    g.fillStyle = 'rgba(255,255,255,0.18)'; g.fillRect(x + 6, y + 6, tw - 12, 6);
  }
}, [7, 9]);
const grainTex = canvasTex(256, 64, (g, w, h) => {
  g.fillStyle = '#4a2a17'; g.fillRect(0, 0, w, h);
  for (let i = 0; i < 1400; i++) {
    g.fillStyle = hash(i) > 0.5 ? 'rgba(25,12,5,0.7)' : 'rgba(120,75,40,0.6)';
    g.fillRect(hash(i + 1) * w, hash(i + 2) * h, 1.5, 1.5);
  }
});
const cremaTex = canvasTex(256, 256, (g, w, h) => {
  const gr = g.createRadialGradient(w / 2, h / 2, 10, w / 2, h / 2, w / 2);
  gr.addColorStop(0, '#e2a85a'); gr.addColorStop(0.7, '#c98a3e'); gr.addColorStop(1, '#8a4f1e');
  g.fillStyle = gr; g.fillRect(0, 0, w, h);
  for (let i = 0; i < 500; i++) {
    g.fillStyle = hash(i) > 0.5 ? 'rgba(255,225,160,0.35)' : 'rgba(110,60,20,0.25)';
    g.beginPath(); g.arc(hash(i + 1) * w, hash(i + 2) * h, 1 + hash(i + 3) * 3, 0, 7); g.fill();
  }
});
const dialTex = canvasTex(512, 512, (g, w, h) => {
  const cx = w / 2, cy = h / 2;
  g.fillStyle = '#f6eedd'; g.beginPath(); g.arc(cx, cy, 250, 0, 7); g.fill();
  const ang = v => (-135 + v / 12 * 270) * Math.PI / 180; // clockwise from up
  // red zone 9-12 kept subtle, green "brew" band 8-10
  const band = (a, b, col) => {
    g.strokeStyle = col; g.lineWidth = 22; g.beginPath();
    g.arc(cx, cy, 200, ang(a) - Math.PI / 2, ang(b) - Math.PI / 2); g.stroke();
  };
  band(8, 10, '#3f9a52'); band(10, 12, '#c8452e');
  g.strokeStyle = '#2a1a12'; g.fillStyle = '#2a1a12';
  for (let v = 0; v <= 12; v += 0.5) {
    const a = ang(v), major = v % 1 === 0, r0 = major ? 170 : 185;
    g.lineWidth = major ? 7 : 3; g.beginPath();
    g.moveTo(cx + r0 * Math.sin(a), cy - r0 * Math.cos(a));
    g.lineTo(cx + 212 * Math.sin(a), cy - 212 * Math.cos(a)); g.stroke();
    if (major && v % 3 === 0) {
      g.font = 'bold 54px Helvetica Neue, Arial'; g.textAlign = 'center'; g.textBaseline = 'middle';
      g.fillText(String(v), cx + 128 * Math.sin(a), cy - 128 * Math.cos(a));
    }
  }
  g.font = 'bold 44px Helvetica Neue, Arial'; g.textAlign = 'center';
  g.fillText('BAR', cx, cy + 120);
});

// ---------- materials ----------
// Machine-cut planes: side cutaway (keeps x <= c) and front cutaway (keeps z <= c). Constant 99 = no cut.
const sidePlane = new THREE.Plane(V(-1, 0, 0), 99);
const frontPlane = new THREE.Plane(V(0, 0, -1), 99);
const pumpPlane = new THREE.Plane(V(-1, 0, 0), 99);
const boilerPlane = new THREE.Plane(V(-1, 0, 0), 99);
const cut = [sidePlane, frontPlane];

const M = {
  body: new THREE.MeshPhysicalMaterial({ name: 'bodyMatteBlack', color: '#161616', roughness: 0.85, metalness: 0, side: THREE.DoubleSide, clippingPlanes: cut }),
  chrome: new THREE.MeshStandardMaterial({ name: 'chrome', color: '#ffffff', metalness: 1, roughness: 0.12, side: THREE.DoubleSide, clippingPlanes: cut }),
  darkMetal: new THREE.MeshStandardMaterial({ color: '#2b2b2e', metalness: 0.6, roughness: 0.35, side: THREE.DoubleSide, clippingPlanes: cut }),
  handle: new THREE.MeshStandardMaterial({ color: '#1c1410', roughness: 0.45, clippingPlanes: cut }),
  puck: new THREE.MeshStandardMaterial({ color: '#4a2a17', roughness: 0.95, side: THREE.DoubleSide, clippingPlanes: cut }),
  button: new THREE.MeshStandardMaterial({ color: '#e2a03a', roughness: 0.3, emissive: '#ff8a1a', emissiveIntensity: 0, clippingPlanes: cut }),
  pump: new THREE.MeshStandardMaterial({ color: '#5a5f66', metalness: 0.7, roughness: 0.35, side: THREE.DoubleSide, clippingPlanes: [pumpPlane] }),
  rotor: new THREE.MeshStandardMaterial({ color: '#ffb23a', roughness: 0.4, metalness: 0.2 }),
  copper: new THREE.MeshStandardMaterial({ color: '#d0803f', metalness: 1, roughness: 0.28, side: THREE.DoubleSide, emissive: '#ff4a10', emissiveIntensity: 0, clippingPlanes: [boilerPlane] }),
  glass: new THREE.MeshPhysicalMaterial({ color: '#dff4ff', roughness: 0.05, transparent: true, opacity: 0.22, depthWrite: false }),
  pipe: new THREE.MeshPhysicalMaterial({ color: '#e8f2f6', roughness: 0.1, transparent: true, opacity: 0.3, depthWrite: false }),
  water: new THREE.MeshStandardMaterial({ color: '#3aa8ff', roughness: 0.1, emissive: '#1a6ad0', emissiveIntensity: 0.35, transparent: true, opacity: 0.85 }),
  waterDot: new THREE.MeshBasicMaterial({ color: '#bfe8ff' }),
  hotWater: new THREE.MeshStandardMaterial({ color: '#3aa8ff', roughness: 0.1, emissive: '#1a6ad0', emissiveIntensity: 0.35, transparent: true, opacity: 0.85 }),
  heater: new THREE.MeshStandardMaterial({ color: '#552010', roughness: 0.4, emissive: '#ff5a10', emissiveIntensity: 0 }),
  coffee: new THREE.MeshStandardMaterial({ color: '#2a1209', roughness: 0.15 }),
  stream: new THREE.MeshStandardMaterial({ color: '#8a4a18', roughness: 0.15, emissive: '#4a2208', emissiveIntensity: 0.4 }),
  crema: new THREE.MeshStandardMaterial({ map: cremaTex, roughness: 0.45 }),
  ceramic: new THREE.MeshPhysicalMaterial({ color: '#fbf7f0', roughness: 0.25, clearcoat: 1, side: THREE.DoubleSide }),
  skin: new THREE.MeshStandardMaterial({ color: '#e3a888', roughness: 0.55 }),
  nail: new THREE.MeshStandardMaterial({ color: '#f3cdbd', roughness: 0.3 }),
  section: new THREE.MeshStandardMaterial({ map: grainTex, roughness: 0.95 }),
  wet: new THREE.MeshStandardMaterial({ color: '#2a170c', roughness: 0.4, emissive: '#0a2a50', emissiveIntensity: 0.35, transparent: true, opacity: 0.85 }),
  steelSection: new THREE.MeshStandardMaterial({ color: '#5d6168', metalness: 0.3, roughness: 0.5 }),
};

function mesh(geo, mat, name, parent, pos, rot) {
  const m = new THREE.Mesh(geo, mat);
  if (name) m.name = name;
  if (pos) m.position.copy(pos);
  if (rot) m.rotation.set(...rot);
  m.castShadow = true; m.receiveShadow = true;
  parent.add(m);
  return m;
}
const group = (name, parent, pos) => { const g = new THREE.Group(); g.name = name; if (pos) g.position.copy(pos); parent.add(g); return g; };

// ---------- café set ----------
const set = group('CafeSet', scene);
mesh(new RoundedBoxGeometry(16, 0.5, 7, 3, 0.08), new THREE.MeshStandardMaterial({ map: woodTex, roughness: 0.55 }), 'counter', set, V(0, -0.25, 0.5));
mesh(new THREE.PlaneGeometry(30, 20), new THREE.MeshStandardMaterial({ map: tileTex, roughness: 0.4 }), 'backdropTiles', set, V(0, 8, -3));
const shelfMat = new THREE.MeshStandardMaterial({ map: woodTex, roughness: 0.6 });
mesh(new THREE.BoxGeometry(6, 0.12, 0.8), shelfMat, 'shelf', set, V(1.6, 5.3, -2.6));
const jarGlass = new THREE.MeshPhysicalMaterial({ color: '#f2e6d6', roughness: 0.08, transparent: true, opacity: 0.35 });
const beanMat = new THREE.MeshStandardMaterial({ color: '#3a1d0e', roughness: 0.7 });
[[-0.6, 0.9], [0.4, 1.2], [1.4, 0.8]].forEach(([x, hgt], i) => {
  mesh(new THREE.CylinderGeometry(0.32, 0.32, hgt, 32), jarGlass, 'jar' + i, set, V(x, 5.36 + hgt / 2, -2.6));
  mesh(new THREE.CylinderGeometry(0.29, 0.29, hgt * 0.7, 32), beanMat, 'jarBeans' + i, set, V(x, 5.36 + hgt * 0.35, -2.6));
});
mesh(new THREE.CylinderGeometry(0.42, 0.42, 0.05, 32), M.ceramic, 'plateOnShelf', set, V(3.4, 5.39, -2.6));
// beans bag left, cup stack right, plant behind
mesh(new RoundedBoxGeometry(1.1, 1.7, 0.7, 3, 0.12), new THREE.MeshStandardMaterial({ color: '#b98a5a', roughness: 0.9 }), 'beanBag', set, V(-2.7, 0.85, -0.6), [0, 0.35, 0]);
mesh(new THREE.PlaneGeometry(0.7, 0.5), new THREE.MeshStandardMaterial({ color: '#2f4a3a', roughness: 0.8 }), 'beanBagLabel', set, V(-2.55, 0.95, -0.25), [0, 0.35, 0]);
for (let i = 0; i < 3; i++) mesh(new THREE.CylinderGeometry(0.34, 0.27, 0.42, 32), M.ceramic, 'stackCup' + i, set, V(-3.5, 0.21 + i * 0.3, 0.9));
mesh(new THREE.CylinderGeometry(0.42, 0.32, 0.7, 24), new THREE.MeshStandardMaterial({ color: '#c46a45', roughness: 0.8 }), 'plantPot', set, V(-2.2, 0.35, -2.1));
const leaf = new THREE.MeshStandardMaterial({ color: '#4f7a3a', roughness: 0.7 });
for (let i = 0; i < 9; i++) mesh(new THREE.SphereGeometry(0.32 + hash(i) * 0.2, 16, 12), leaf, 'leaf' + i, set,
  V(-2.2 + (hash(i + 1) - 0.5) * 0.9, 1.0 + hash(i + 2) * 0.9, -2.1 + (hash(i + 3) - 0.5) * 0.6));
// pendant lamp
const lamp = group('pendantLamp', set, V(-1.7, 6.6, 0.6));
mesh(new THREE.CylinderGeometry(0.01, 0.01, 4, 6), M.handle, 'cord', lamp, V(0, 2.4, 0));
mesh(new THREE.ConeGeometry(0.75, 0.75, 40, 1, true), new THREE.MeshStandardMaterial({ color: '#2f3b33', roughness: 0.5, side: THREE.DoubleSide }), 'shade', lamp, V(0, 0, 0));
mesh(new THREE.SphereGeometry(0.2, 20, 16), new THREE.MeshBasicMaterial({ color: '#ffe2a8' }), 'bulb', lamp, V(0, -0.3, 0)).castShadow = false;
const lampLight = new THREE.PointLight('#ffc27a', 8, 12, 2); lampLight.position.set(-1.7, 6.2, 0.6); scene.add(lampLight);

// ---------- lights ----------
scene.add(new THREE.HemisphereLight('#ffe9d2', '#3a2216', 0.7));
const key = new THREE.DirectionalLight('#ffe0b8', 3.0);
key.position.set(-5, 9, 8); key.castShadow = true;
key.shadow.mapSize.set(2048, 2048); key.shadow.bias = -0.0015; key.shadow.normalBias = 0.02;
Object.assign(key.shadow.camera, { left: -6, right: 6, top: 7, bottom: -3, near: 1, far: 30 });
scene.add(key);
const rim = new THREE.DirectionalLight('#ffad6a', 3.2); rim.position.set(6, 6, -7); scene.add(rim);
const rim2 = new THREE.DirectionalLight('#ffd2a0', 1.2); rim2.position.set(-7, 4, -5); scene.add(rim2);

// ---------- espresso machine ----------
const machine = group('EspressoMachine', scene);
// body: x -1.6..1.6, y 0.15..3.9, z -1.3..1.3 (front face z = 1.3)
mesh(new RoundedBoxGeometry(3.2, 3.75, 2.6, 4, 0.2), M.body, 'body', machine, V(0, 2.025, 0));
[[-1.3, -1.0], [1.3, -1.0], [-1.3, 1.0], [1.3, 1.0]].forEach(([x, z], i) =>
  mesh(new THREE.CylinderGeometry(0.12, 0.14, 0.15, 16), M.darkMetal, 'foot' + i, machine, V(x, 0.075, z)));
mesh(new THREE.BoxGeometry(2.9, 0.06, 2.3), M.chrome, 'cupWarmerTray', machine, V(0, 3.93, 0));
mesh(new THREE.BoxGeometry(3.24, 0.12, 0.08), M.chrome, 'trimFront', machine, V(0, 3.55, 1.3));
// drip tray (cup sits on its grate at y = 0.5)
const drip = group('dripTray', machine);
mesh(new RoundedBoxGeometry(2.1, 0.45, 0.95, 2, 0.05), M.chrome, 'dripTrayBase', drip, V(0, 0.225, 1.77));
for (let i = 0; i < 9; i++) mesh(new THREE.BoxGeometry(1.9, 0.03, 0.04), M.darkMetal, 'grateBar' + i, drip, V(0, 0.465, 1.4 + i * 0.09));

// pressure gauge (front, upper left)
const gauge = group('pressureGauge', machine, V(-0.85, 3.0, 1.3));
mesh(new THREE.TorusGeometry(0.39, 0.05, 16, 64), M.chrome, 'gaugeBezel', gauge, V(0, 0, 0.06));
mesh(new THREE.CylinderGeometry(0.4, 0.4, 0.06, 48), M.chrome, 'gaugeBack', gauge, V(0, 0, 0.02), [Math.PI / 2, 0, 0]);
mesh(new THREE.CircleGeometry(0.37, 64), new THREE.MeshStandardMaterial({ map: dialTex, roughness: 0.5, clippingPlanes: cut }), 'gaugeDial', gauge, V(0, 0, 0.055));
const needle = group('gaugeNeedle', gauge, V(0, 0, 0.07));
mesh(new THREE.BoxGeometry(0.025, 0.3, 0.01), new THREE.MeshStandardMaterial({ color: '#c8281e', roughness: 0.4, clippingPlanes: cut }), 'needleBar', needle, V(0, 0.12, 0));
mesh(new THREE.CylinderGeometry(0.035, 0.035, 0.03, 20), M.chrome, 'needleHub', needle, V(0, 0, 0.01), [Math.PI / 2, 0, 0]);
mesh(new THREE.CircleGeometry(0.37, 64), new THREE.MeshPhysicalMaterial({ color: '#ffffff', roughness: 0.02, transparent: true, opacity: 0.12, clippingPlanes: cut }), 'gaugeGlass', gauge, V(0, 0, 0.1));

// brew button (front, upper right)
const brewButton = group('brewButton', machine, V(0.85, 3.0, 1.3));
mesh(new THREE.TorusGeometry(0.17, 0.035, 16, 48), M.chrome, 'buttonRing', brewButton, V(0, 0, 0.02));
const buttonCap = mesh(new THREE.CylinderGeometry(0.13, 0.13, 0.12, 40), M.button, 'buttonCap', brewButton, V(0, 0, 0.06), [Math.PI / 2, 0, 0]);

// group head (protrudes from the front face; shower screen at y = 2.0)
const groupHead = group('groupHead', machine, V(0, 0, 1.75));
mesh(new THREE.BoxGeometry(0.7, 0.4, 0.5), M.chrome, 'groupNeck', groupHead, V(0, 2.3, -0.3));
mesh(new THREE.CylinderGeometry(0.46, 0.5, 0.42, 48), M.chrome, 'groupBody', groupHead, V(0, 2.21, 0));
mesh(new THREE.CylinderGeometry(0.43, 0.43, 0.01, 48), M.darkMetal, 'showerScreen', groupHead, V(0, 1.995, 0));

// portafilter: basket y 1.66..1.98 (open top), puck y 1.70..1.86, spouts below
const portafilter = group('portafilter', machine, V(0, 0, 1.75));
mesh(new THREE.CylinderGeometry(0.43, 0.38, 0.32, 48, 1, true), M.chrome, 'basket', portafilter, V(0, 1.82, 0));
mesh(new THREE.CylinderGeometry(0.38, 0.38, 0.02, 48), M.chrome, 'basketFloor', portafilter, V(0, 1.67, 0));
mesh(new THREE.TorusGeometry(0.43, 0.025, 12, 48), M.chrome, 'basketLip', portafilter, V(0, 1.98, 0), [Math.PI / 2, 0, 0]);
const puck = mesh(new THREE.CylinderGeometry(0.39, 0.38, 0.16, 48), M.puck, 'coffeePuck', portafilter, V(0, 1.78, 0));
const hDir = V(0.85, -0.1, 0.5).normalize();
const handle = mesh(new THREE.CylinderGeometry(0.07, 0.09, 1.2, 24), M.handle, 'portafilterHandle', portafilter,
  V(0, 1.82, 0).add(hDir.clone().multiplyScalar(1.0)));
handle.quaternion.setFromUnitVectors(V(0, 1, 0), hDir);
mesh(new THREE.BoxGeometry(0.42, 0.12, 0.18), M.chrome, 'spoutBlock', portafilter, V(0, 1.6, 0));
const spoutGeo = new THREE.CylinderGeometry(0.035, 0.045, 0.22, 16);
mesh(spoutGeo, M.chrome, 'spoutLeft', portafilter, V(-0.12, 1.45, 0), [0, 0, -0.15]);
mesh(spoutGeo, M.chrome, 'spoutRight', portafilter, V(0.12, 1.45, 0), [0, 0, 0.15]);
const SPOUT_TIP_Y = 1.34, SPOUT_X = 0.135;

// front-cutaway section faces (only visible when the front cut is active), all at z = 1.75
const sections = group('cutawaySections', machine, V(0, 0, 1.7505));
mesh(new THREE.PlaneGeometry(0.92, 0.42), M.steelSection, 'groupHeadSection', sections, V(0, 2.21, 0));
const chamber = mesh(new THREE.PlaneGeometry(0.6, 0.1), M.water, 'groupWaterChamber', sections, V(0, 2.1, 0.001));
mesh(new THREE.PlaneGeometry(0.76, 0.16), M.section, 'puckSection', sections, V(0, 1.78, 0));
const wetFront = mesh(new THREE.PlaneGeometry(0.76, 1), M.wet, 'puckWetFront', sections, V(0, 1.86, 0.001));
const headWater = mesh(new THREE.PlaneGeometry(0.76, 1), M.water, 'headspaceWater', sections, V(0, 2.0, 0.001));
mesh(new THREE.PlaneGeometry(0.06, 0.32), M.steelSection, 'basketWallL', sections, V(-0.41, 1.82, 0));
mesh(new THREE.PlaneGeometry(0.06, 0.32), M.steelSection, 'basketWallR', sections, V(0.41, 1.82, 0));
mesh(new THREE.PlaneGeometry(0.8, 0.03), M.steelSection, 'basketFloorSection', sections, V(0, 1.67, 0));
sections.traverse(o => { o.castShadow = false; });

// ---------- internals (water path) ----------
const internals = group('internals', machine);
// water tank: back of the machine
const waterTank = group('waterTank', internals);
mesh(new THREE.BoxGeometry(1.3, 3.0, 0.45), M.glass, 'tankGlass', waterTank, V(-0.25, 2.1, -0.975)).castShadow = false;
const tankWater = mesh(new THREE.BoxGeometry(1.24, 1, 0.39), M.water, 'tankWater', waterTank, V(-0.25, 0.63, -0.975));
// pump: axis along x, opened by its own cut plane so the rotor shows
const pump = group('pump', internals, V(0.05, 0.75, 0.0));
mesh(new THREE.CylinderGeometry(0.3, 0.3, 0.7, 40, 1, true), M.pump, 'pumpHousing', pump, V(0, 0, 0), [0, 0, Math.PI / 2]);
mesh(new THREE.CylinderGeometry(0.3, 0.3, 0.02, 40), M.pump, 'pumpEndCap', pump, V(-0.35, 0, 0), [0, 0, Math.PI / 2]);
const pumpWater = mesh(new THREE.CircleGeometry(0.28, 40), M.water, 'pumpWater', pump, V(-0.2, 0, 0), [0, Math.PI / 2, 0]);
const rotor = group('pumpRotor', pump, V(0.0, 0, 0));
mesh(new THREE.CylinderGeometry(0.06, 0.06, 0.12, 20), M.rotor, 'rotorHub', rotor, V(0, 0, 0), [0, 0, Math.PI / 2]);
for (let i = 0; i < 4; i++) {
  const b = mesh(new THREE.BoxGeometry(0.06, 0.5, 0.07), M.rotor, 'rotorBlade' + i, rotor);
  b.rotation.x = i * Math.PI / 4;
}
// boiler: vertical copper cylinder, cut in half by its own plane to show water + heater
const boiler = group('boiler', internals, V(-0.15, 2.4, 0.2));
mesh(new THREE.CylinderGeometry(0.5, 0.5, 1.2, 48, 1, true), M.copper, 'boilerShell', boiler);
mesh(new THREE.CylinderGeometry(0.5, 0.5, 0.03, 48), M.copper, 'boilerBottom', boiler, V(0, -0.6, 0));
mesh(new THREE.CylinderGeometry(0.5, 0.5, 0.03, 48), M.copper, 'boilerTop', boiler, V(0, 0.6, 0));
const boilerWaterGeo = new THREE.CylinderGeometry(0.46, 0.46, 1, 40); boilerWaterGeo.translate(0, 0.5, 0);
const boilerWater = mesh(boilerWaterGeo, M.hotWater, 'boilerWater', boiler, V(0, -0.58, 0));
const helix = [];
for (let i = 0; i <= 120; i++) { const a = i / 120 * Math.PI * 6; helix.push(V(Math.cos(a) * 0.34, -0.5 + i / 120 * 0.3, Math.sin(a) * 0.34)); }
mesh(new THREE.TubeGeometry(new THREE.CatmullRomCurve3(helix), 240, 0.025, 8), M.heater, 'heaterCoil', boiler);
const boilerGlow = new THREE.PointLight('#ff6a20', 0, 3, 2); boilerGlow.position.set(0.1, -0.2, 0); boiler.add(boilerGlow);
const bubbles = new THREE.InstancedMesh(new THREE.SphereGeometry(0.025, 10, 8), new THREE.MeshBasicMaterial({ color: '#ffe6c8', transparent: true, opacity: 0.8 }), 30);
bubbles.name = 'boilerBubbles'; boiler.add(bubbles);

// pipes with an animated water fill + flow dots
function makePipe(name, pts) {
  const curve = new THREE.CatmullRomCurve3(pts);
  const g = group(name, internals);
  mesh(new THREE.TubeGeometry(curve, 64, 0.07, 12), M.pipe, name + 'Glass', g).castShadow = false;
  const fill = mesh(new THREE.TubeGeometry(curve, 64, 0.05, 12), M.water, name + 'Water', g);
  const dots = new THREE.InstancedMesh(new THREE.SphereGeometry(0.03, 8, 6), M.waterDot, 14);
  dots.name = name + 'Flow'; g.add(dots);
  return { curve, fill, dots, n: 64 * 12 * 6 };
}
const pipes = {
  tankToPump: makePipe('pipeTankToPump', [V(-0.05, 0.62, -0.95), V(0.05, 0.42, -0.65), V(0.05, 0.45, -0.32), V(0.05, 0.62, -0.25)]),
  pumpToBoiler: makePipe('pipePumpToBoiler', [V(0.05, 1.05, 0.0), V(0.05, 1.35, 0.15), V(-0.05, 1.6, 0.2), V(-0.1, 1.82, 0.2)]),
  boilerToGroup: makePipe('pipeBoilerToGroup', [V(-0.15, 2.7, 0.7), V(-0.05, 2.7, 1.1), V(0, 2.55, 1.45), V(0, 2.42, 1.62)]),
};
const tmpM = new THREE.Matrix4(), tmpQ = new THREE.Quaternion(), tmpS = new THREE.Vector3(), tmpP = new THREE.Vector3();
function setInstance(im, i, pos, s) { tmpS.setScalar(s); tmpM.compose(pos, tmpQ, tmpS); im.setMatrixAt(i, tmpM); }
function updatePipe(p, fill, t, speed = 0.9) {
  p.fill.geometry.setDrawRange(0, Math.floor(fill * 64) * 12 * 6);
  p.fill.visible = fill > 0;
  for (let i = 0; i < 14; i++) {
    const u = frac(i / 14 + t * speed);
    setInstance(p.dots, i, p.curve.getPointAt(u, tmpP), fill >= 1 ? 1 : (u < fill ? 1 : 0));
  }
  p.dots.instanceMatrix.needsUpdate = true;
}

// water in the group head (front cutaway): streaks from the shower screen, drops through the puck
const streaks = new THREE.InstancedMesh(new THREE.CylinderGeometry(0.012, 0.012, 1, 6), M.waterDot, 16);
streaks.name = 'showerStreaks'; machine.add(streaks);
const perc = new THREE.InstancedMesh(new THREE.SphereGeometry(0.014, 8, 6), M.waterDot, 36);
perc.name = 'percolationDrops'; machine.add(perc);
const drops = new THREE.InstancedMesh(new THREE.SphereGeometry(0.03, 10, 8), M.stream, 6);
drops.name = 'spoutDrops'; machine.add(drops);

// ---------- cup (named "cup"), coffee, crema, streams ----------
const cup = group('cup', scene, V(0, 0.5, 1.75));
const prof = [[0, 0], [0.24, 0], [0.3, 0.04], [0.34, 0.2], [0.36, 0.42], [0.37, 0.5], [0.34, 0.5], [0.32, 0.3], [0.29, 0.1], [0.2, 0.06], [0, 0.06]].map(([x, y]) => new THREE.Vector2(x, y));
mesh(new THREE.LatheGeometry(prof, 64), M.ceramic, 'cupBody', cup);
const cupHandle = mesh(new THREE.TorusGeometry(0.12, 0.032, 12, 32, Math.PI * 1.3), M.ceramic, 'cupHandle', cup, V(0.42, 0.28, 0), [0, 0, -Math.PI * 0.65]);
const saucerProf = [[0, 0], [0.5, 0], [0.62, 0.06], [0.6, 0.07], [0.45, 0.03], [0, 0.03]].map(([x, y]) => new THREE.Vector2(x, y));
mesh(new THREE.LatheGeometry(saucerProf, 64), M.ceramic, 'saucer', cup, V(0, -0.005, 0));
const coffeeGeo = new THREE.CylinderGeometry(0.315, 0.29, 1, 48); coffeeGeo.translate(0, 0.5, 0);
const coffee = mesh(coffeeGeo, M.coffee, 'coffee', cup, V(0, 0.07, 0));
const crema = mesh(new THREE.CircleGeometry(1, 48), M.crema, 'crema', cup, V(0, 0.08, 0), [-Math.PI / 2, 0, 0]);
const streamGeo = new THREE.CylinderGeometry(0.018, 0.014, 1, 12); streamGeo.translate(0, -0.5, 0); // hangs down from its origin
const streams = [-1, 1].map(s => mesh(streamGeo, M.stream, s < 0 ? 'streamLeft' : 'streamRight', scene, V(s * SPOUT_X, SPOUT_TIP_Y, 1.75)));

// ---------- steam (last line only) ----------
const steamTex = canvasTex(128, 128, (g, w, h) => {
  const gr = g.createRadialGradient(w / 2, h / 2, 0, w / 2, h / 2, w / 2);
  gr.addColorStop(0, 'rgba(255,255,255,1)'); gr.addColorStop(0.4, 'rgba(255,255,255,0.45)'); gr.addColorStop(1, 'rgba(255,255,255,0)');
  g.fillStyle = gr; g.fillRect(0, 0, w, h);
});
const steam = group('steam', cup);
const STEAM_N = 16;
for (let i = 0; i < STEAM_N; i++) {
  const s = new THREE.Sprite(new THREE.SpriteMaterial({ map: steamTex, color: '#fff6ec', transparent: true, depthWrite: false, depthTest: false, opacity: 0 }));
  s.renderOrder = 5; // drawn over the cup so the wisps visibly leave the coffee surface
  s.name = 'steamPuff' + i; steam.add(s);
}
const STEAM_A = 25.485, STEAM_B = 27.026;

// ---------- finger (hook) ----------
const hand = group('pressingHand', scene);
mesh(new THREE.CapsuleGeometry(0.085, 0.5, 8, 16), M.skin, 'indexFinger', hand, V(0, 0, 0.33), [Math.PI / 2, 0, 0]);
mesh(new THREE.SphereGeometry(0.06, 16, 12), M.nail, 'fingerNail', hand, V(0, 0.055, 0.12)).scale.set(1, 0.35, 1.3);
mesh(new RoundedBoxGeometry(0.55, 0.36, 0.6, 3, 0.15), M.skin, 'palm', hand, V(0.18, -0.1, 0.85));
for (let i = 0; i < 3; i++) mesh(new THREE.CapsuleGeometry(0.08, 0.18, 6, 12), M.skin, 'curledFinger' + i, hand, V(0.06 + i * 0.16, -0.22, 0.6), [0.9, 0, 0]);
mesh(new THREE.CapsuleGeometry(0.09, 0.3, 6, 12), M.skin, 'thumb', hand, V(-0.18, -0.12, 0.62), [1.2, 0.5, 0]);
hand.rotation.set(0.12, 0.35, 0);

// ---------- callout labels ----------
function label(text, sub, pos, size) {
  const c = document.createElement('canvas'); c.width = 768; c.height = 220;
  const g = c.getContext('2d');
  g.fillStyle = 'rgba(32,18,10,0.86)'; g.beginPath(); g.roundRect(8, 8, 752, 204, 100); g.fill();
  g.strokeStyle = '#f0b25a'; g.lineWidth = 6; g.stroke();
  g.fillStyle = '#fff3e0'; g.textAlign = 'center'; g.textBaseline = 'middle';
  g.font = `800 ${sub ? 84 : 96}px Helvetica Neue, Arial`;
  g.fillText(text, 384, sub ? 90 : 112);
  if (sub) { g.fillStyle = '#f0b25a'; g.font = '700 62px Helvetica Neue, Arial'; g.fillText(sub, 384, 165); }
  const tex = new THREE.CanvasTexture(c); tex.colorSpace = THREE.SRGBColorSpace;
  const s = new THREE.Sprite(new THREE.SpriteMaterial({ map: tex, depthTest: false, transparent: true }));
  s.name = 'label:' + text; s.position.copy(pos); s.renderOrder = 10; s.userData.size = size;
  scene.add(s); return s;
}
const labels = [
  { s: label('WATER TANK', 'cold water', V(0.4, 3.35, -0.9), 1.05), a: 4.2, b: 6.35 },
  { s: label('PUMP', null, V(0.5, 1.2, 0.45), 0.7), a: 4.5, b: 6.35 },
  { s: label('BOILER', '93 °C', V(0.4, 3.32, 0.3), 0.85), a: 7.0, b: 9.6 },
  { s: label('9 BAR', '9x the air around you', V(-0.85, 2.42, 1.6), 0.72), a: 11.2, b: 13.8 },
  { s: label('COFFEE PUCK', null, V(0, 1.47, 1.95), 0.55), a: 14.3, b: 17.05 },
  { s: label('~25 SECONDS', 'water squeezes through', V(0, 1.43, 1.95), 0.55), a: 17.3, b: 19.76 },
  { s: label('GOLDEN CREMA', null, V(0, 1.24, 1.75), 0.36), a: 20.4, b: 22.95 },
];

// ---------- camera keys (two keys at the same time = cut) ----------
const K = (t, p, g, fov = 40) => ({ t, p, g, fov });
const camKeys = [
  K(0, V(4.6, 4.0, 10.6), V(0, 2.2, 0.6)),
  K(3.932, V(3.3, 3.4, 7.8), V(0.25, 2.3, 0.9)),
  K(3.932, V(6.8, 1.7, 0.3), V(0, 1.5, -0.45)),          // cut: side cutaway (pump)
  K(6.0, V(6.0, 1.6, 0.1), V(0, 1.4, -0.45)),
  K(6.7, V(5.0, 2.7, 2.0), V(-0.1, 2.15, 0.2)),          // glide up to the boiler
  K(9.593, V(4.3, 2.6, 1.55), V(-0.1, 2.3, 0.2)),
  K(9.593, V(-0.6, 3.05, 4.9), V(-0.85, 2.98, 1.3), 35), // cut: gauge
  K(13.79, V(-0.75, 3.0, 4.0), V(-0.85, 2.98, 1.3), 35),
  K(13.79, V(0, 1.9, 4.6), V(0, 1.86, 1.75), 35),        // cut: front cutaway (puck)
  K(17.0, V(0, 1.86, 4.1), V(0, 1.82, 1.75), 35),
  K(19.764, V(0.25, 1.72, 3.8), V(0, 1.7, 1.75), 35),
  K(19.764, V(0.35, 2.4, 3.5), V(0, 0.85, 1.75), 35),    // cut: into the cup (crema)
  K(22.949, V(0.25, 2.15, 3.05), V(0, 0.85, 1.75), 35),
  K(22.949, V(1.9, 1.25, 4.3), V(0, 1.15, 1.75), 35),    // cut: streams into the cup
  K(25.36, V(1.6, 1.2, 3.8), V(0, 1.15, 1.75), 35),
  K(25.36, V(2.9, 1.9, 7.4), V(0.5, 1.3, 2.0), 38),     // cut: final hero
  K(FINAL_MOVE_END, V(2.4, 1.7, 6.7), V(0.55, 1.25, 2.1), 38),
];
function updateCamera(t) {
  let i = 0;
  while (i < camKeys.length - 2 && camKeys[i + 1].t <= t) i++;
  const a = camKeys[i], b = camKeys[i + 1];
  const u = b.t > a.t ? ease(ramp(t, a.t, b.t)) : 1;
  camera.position.lerpVectors(a.p, b.p, u);
  camera.fov = a.fov + (b.fov - a.fov) * u;
  camera.updateProjectionMatrix();
  camera.lookAt(tmpP.lerpVectors(a.g, b.g, u));
}

// ---------- timeline ----------
const BLUE = new THREE.Color('#3aa8ff'), HOT = new THREE.Color('#ff7a1a');
const BLUE_E = new THREE.Color('#1a6ad0'), HOT_E = new THREE.Color('#ff3a00');
const CUP_LEVEL_MAX = 0.38;

export function renderAt(t) {
  t = clamp(t, 0, DURATION);

  // hook: finger arrives, presses the brew button at ~1.6 s, holds, leaves before the cut
  const inn = smooth(t, 0.5, 1.45), press = smooth(t, 1.45, 1.7) - smooth(t, 3.3, 3.55), out = smooth(t, 3.55, 3.93);
  hand.visible = t < 3.93;
  hand.position.set(0.85 + (1 - inn + out) * 1.3, 3.0 + (1 - inn + out) * 0.4, 1.42 + (1 - inn + out) * 1.6 - press * 0.05);
  buttonCap.position.z = 0.06 - press * 0.045;
  M.button.emissiveIntensity = smooth(t, 1.6, 1.8) * 1.6;

  // cutaways
  const side = t >= 3.932 && t < 9.593, front = t >= 13.79 && t < 19.764;
  sidePlane.constant = side ? 1.6 - 1.15 * smooth(t, 3.932, 4.45) : 99;   // slices the right side panel away
  pumpPlane.constant = side ? 0.12 : 99;
  boilerPlane.constant = side ? -0.15 : 99;
  frontPlane.constant = front ? 1.75 : 99;
  internals.visible = side;
  sections.visible = front;

  // pump: tank drains, water runs tank -> pump, rotor spins
  tankWater.scale.y = 2.6 - 0.8 * smooth(t, 4.3, 9.4);
  tankWater.position.y = 0.63 + tankWater.scale.y / 2; // base stays on the tank floor
  updatePipe(pipes.tankToPump, smooth(t, 4.3, 5.4), t);
  pumpWater.visible = t > 5.3;
  rotor.rotation.x = Math.max(0, t - 4.2) * 9;
  // boiler: water forced in, then heats up (colour + glow + bubbles)
  updatePipe(pipes.pumpToBoiler, smooth(t, 6.3, 7.1), t, 1.2);
  const level = 0.25 + 0.65 * smooth(t, 6.9, 8.6), heat = smooth(t, 6.7, 7.7);
  boilerWater.scale.y = level * 1.16;
  M.hotWater.color.lerpColors(BLUE, HOT, heat);
  M.hotWater.opacity = 0.85 + 0.1 * heat;
  M.hotWater.emissive.lerpColors(BLUE_E, HOT_E, heat);
  M.hotWater.emissiveIntensity = 0.35 + heat * 0.9;
  M.heater.emissiveIntensity = heat * 3;
  M.copper.emissiveIntensity = heat * 0.18;
  boilerGlow.intensity = heat * 8;
  for (let i = 0; i < 30; i++) {
    const ph = frac(hash(i) + t * (0.5 + hash(i + 7) * 0.5)), r = Math.sqrt(hash(i + 3)) * 0.38, a = hash(i + 5) * 6.283;
    setInstance(bubbles, i, tmpP.set(Math.cos(a) * r, -0.55 + ph * level * 1.16, Math.sin(a) * r), heat > 0.2 ? 0.6 + hash(i + 2) : 0);
  }
  bubbles.instanceMatrix.needsUpdate = true;
  updatePipe(pipes.boilerToGroup, smooth(t, 8.6, 9.5), t);

  // pressure: needle 0 -> 9 bar (slight settle), holds
  const bar = 9 * backOut(ramp(t, 9.9, 11.3));
  needle.rotation.z = -(-135 + bar / 12 * 270) * Math.PI / 180;

  // puck: hot water slams down from the shower screen, then percolates through
  const slam = smooth(t, 14.0, 14.55);
  chamber.visible = front;
  headWater.scale.y = Math.max(0.001, 0.14 * slam);
  headWater.position.y = 2.0 - 0.07 * slam;
  for (let i = 0; i < 16; i++) {
    const x = (i / 15 - 0.5) * 0.66, ph = frac(hash(i) + t * 3.2), len = 0.06;
    const on = front && t > 13.95 && t < 17.2;
    tmpQ.identity();
    setInstance(streaks, i, tmpP.set(x, 2.0 - len / 2 - ph * (0.14 - len) * (1 - slam * 0.7), 1.76), on ? 1 : 0);
    streaks.getMatrixAt(i, tmpM); tmpM.scale(V(1, len, 1)); streaks.setMatrixAt(i, tmpM);
  }
  streaks.instanceMatrix.needsUpdate = true;
  puck.scale.y = 1 - 0.06 * Math.sin(Math.PI * ramp(t, 14.4, 14.9));
  const wet = smooth(t, 15.6, 19.4);
  wetFront.scale.y = Math.max(0.001, 0.16 * wet);
  wetFront.position.y = 1.86 - 0.08 * wet;
  for (let i = 0; i < 36; i++) {
    const ph = frac(hash(i + 40) + t * 0.45), x = (hash(i + 11) - 0.5) * 0.7, y = 1.855 - ph * 0.15;
    const on = front && t > 15.4 && (1.86 - y) < 0.16 * wet + 0.02;
    setInstance(perc, i, tmpP.set(x, y, 1.758), on ? 1 : 0);
  }
  perc.instanceMatrix.needsUpdate = true;
  for (let i = 0; i < 6; i++) {
    const ph = frac(i / 3 + t * 1.6), on = t > 18.8 && t < 19.95;
    setInstance(drops, i, tmpP.set((i % 2 ? 1 : -1) * SPOUT_X, SPOUT_TIP_Y - ph * 0.5, 1.75), on ? 0.8 : 0);
  }
  drops.instanceMatrix.needsUpdate = true;

  // cup fills; two streams 19.9 -> 25.25; final shot the full cup sits on the counter
  const fill = t >= 25.36 ? 1 : smooth(t, 19.95, 25.2);
  const lv = 0.02 + CUP_LEVEL_MAX * fill;
  coffee.scale.y = lv; coffee.visible = fill > 0.01;
  crema.position.y = 0.071 + lv; crema.visible = fill > 0.01;
  crema.scale.setScalar(0.29 + 0.025 * (lv / 0.4));
  const surfaceY = 0.5 + 0.07 + lv;
  for (const s of streams) {
    const grow = smooth(t, 19.89, 20.25), stop = smooth(t, 24.95, 25.3);
    const top = SPOUT_TIP_Y - stop * (SPOUT_TIP_Y - surfaceY);
    const len = Math.max(0.001, (SPOUT_TIP_Y - surfaceY) * grow - (SPOUT_TIP_Y - top));
    s.visible = t > 19.89 && t < 25.3;
    s.position.y = top; s.scale.y = len;
  }
  if (t >= 25.36) { cup.position.set(0.85, 0, 3.0); cup.rotation.y = -0.5; }
  else { cup.position.set(0, 0.5, 1.75); cup.rotation.y = 0; }

  // soft steam rising from the cup during the last line
  const steamOn = smooth(t, STEAM_A, STEAM_A + 0.35) * (1 - smooth(t, STEAM_B - 0.3, STEAM_B));
  steam.visible = t >= STEAM_A && t < STEAM_B;
  steam.children.forEach((s, i) => {
    const ph = frac(i / STEAM_N + (t - STEAM_A) * 0.45);           // 0 at the coffee surface -> 1 at the top
    const sway = Math.sin(t * 1.3 + i * 1.7) * 0.06 * ph;
    s.position.set((hash(i + 80) - 0.5) * 0.3 + sway, 0.53 + ph * 0.9, (hash(i + 90) - 0.5) * 0.2);
    s.scale.setScalar(0.16 + ph * 0.35);
    s.material.opacity = steamOn * 0.4 * clamp(ph * 12) * (1 - ph);
  });

  // labels pop in / out
  for (const L of labels) {
    const k = backOut(ramp(t, L.a, L.a + 0.35)) * (1 - smooth(t, L.b - 0.2, L.b));
    L.s.visible = t >= L.a && t < L.b;
    L.s.scale.set(L.s.userData.size * k, L.s.userData.size * k * 220 / 768, 1);
  }

  updateCamera(t);
  renderer.render(scene, camera);
}

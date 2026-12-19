// Inside a Breville Barista Express (BES870) — 3D explainer, 1080x1920 @ 30 fps, 49.2 s.
// Everything is a pure function of time: setTime(t) poses the whole scene and renders one frame.
// Units: metres. x = right, y = up, z = toward the viewer (front of the machine). Counter top at y = 0.
import * as THREE from 'three';
import { RoomEnvironment } from 'three/addons/environments/RoomEnvironment.js';

export const DURATION = 49.2;
const V = (x, y, z) => new THREE.Vector3(x, y, z);

// ---------- timing helpers ----------
const clamp01 = x => Math.min(1, Math.max(0, x));
const lerp = (a, b, k) => a + (b - a) * k;
const ease = (a, b, t) => { const x = clamp01((t - a) / (b - a)); return x * x * x * (x * (x * 6 - 15) + 10); };
const win = (t, a, b, f = 0.4) => Math.min(ease(a - f, a, t), 1 - ease(b, b + f, t)); // fade-in at a, fade-out at b
// keys: [[time, ...values]] -> eased interpolation between neighbouring keys
function track(keys, t) {
  if (t <= keys[0][0]) return keys[0].slice(1);
  for (let i = 1; i < keys.length; i++) {
    if (t <= keys[i][0]) { const k = ease(keys[i - 1][0], keys[i][0], t); return keys[i].slice(1).map((v, j) => lerp(keys[i - 1][j + 1], v, k)); }
  }
  return keys[keys.length - 1].slice(1);
}
function rng(seed) { return () => (seed = (seed * 16807) % 2147483647) / 2147483647; }

// ---------- renderer / scene ----------
export const renderer = new THREE.WebGLRenderer({ antialias: true, preserveDrawingBuffer: true });
renderer.toneMapping = THREE.ACESFilmicToneMapping;
renderer.toneMappingExposure = 1.05;
renderer.shadowMap.enabled = true;
renderer.shadowMap.type = THREE.PCFSoftShadowMap;
renderer.localClippingEnabled = true;
document.body.appendChild(renderer.domElement);

const scene = new THREE.Scene();
scene.background = new THREE.Color(0x1d1a17);
const pmrem = new THREE.PMREMGenerator(renderer);
scene.environment = pmrem.fromScene(new RoomEnvironment(), 0.04).texture;
scene.environmentIntensity = 0.75;
const camera = new THREE.PerspectiveCamera(40, 9 / 16, 0.01, 20);

// ---------- procedural textures ----------
function canvasTex(w, h, draw, srgb = true) {
  const c = document.createElement('canvas'); c.width = w; c.height = h;
  draw(c.getContext('2d'), w, h);
  const t = new THREE.CanvasTexture(c);
  if (srgb) t.colorSpace = THREE.SRGBColorSpace;
  t.anisotropy = 8;
  return t;
}
const brushed = canvasTex(1024, 1024, (g, w, h) => {
  const r = rng(7); g.fillStyle = '#8a8a8a'; g.fillRect(0, 0, w, h);
  for (let i = 0; i < 6000; i++) { const v = 90 + r() * 90 | 0; g.fillStyle = `rgba(${v},${v},${v},0.25)`; g.fillRect(0, r() * h, w, 1 + r() * 1.5); }
}, false);
brushed.wrapS = brushed.wrapT = THREE.RepeatWrapping; brushed.repeat.set(4, 4);
const wood = canvasTex(2048, 1024, (g, w, h) => {
  const r = rng(11); g.fillStyle = '#8c5a35'; g.fillRect(0, 0, w, h);
  for (let b = 0; b < 9; b++) { g.fillStyle = `rgba(${120 + r() * 50 | 0},${70 + r() * 30 | 0},${35 + r() * 20 | 0},0.55)`; g.fillRect(0, b * h / 9, w, h / 9); }
  for (let i = 0; i < 1400; i++) {
    const y = r() * h; g.strokeStyle = `rgba(50,25,10,${0.05 + r() * 0.12})`; g.lineWidth = 1 + r() * 2; g.beginPath(); g.moveTo(0, y);
    for (let x = 0; x <= w; x += 64) g.lineTo(x, y + Math.sin(x / 300 + i) * 6 * r()); g.stroke();
  }
  g.fillStyle = 'rgba(40,20,8,0.5)'; for (let b = 1; b < 9; b++) g.fillRect(0, b * h / 9, w, 2);
});
wood.wrapS = wood.wrapT = THREE.RepeatWrapping;
const tiles = canvasTex(1024, 1024, (g, w, h) => {
  const r = rng(3); g.fillStyle = '#b9b2a6'; g.fillRect(0, 0, w, h);
  const tw = 128, th = 64;
  for (let row = 0; row < h / th; row++) for (let col = -1; col < w / tw + 1; col++) {
    const x = col * tw + (row % 2) * tw / 2, v = 228 + r() * 14 | 0;
    const grd = g.createLinearGradient(0, row * th, 0, row * th + th);
    grd.addColorStop(0, `rgb(${v},${v - 3},${v - 9})`); grd.addColorStop(1, `rgb(${v - 14},${v - 17},${v - 22})`);
    g.fillStyle = grd; g.fillRect(x + 3, row * th + 3, tw - 6, th - 6);
  }
});
tiles.wrapS = tiles.wrapT = THREE.RepeatWrapping; tiles.repeat.set(10, 10);
const grilleTex = canvasTex(512, 256, (g, w, h) => {
  g.fillStyle = '#18191b'; g.fillRect(0, 0, w, h); g.fillStyle = '#050506';
  for (let x = 12; x < w - 8; x += 16) g.fillRect(x, 14, 8, h - 28);
});
const gaugeTex = canvasTex(512, 512, (g, w) => {
  const c = w / 2, R = 230;
  g.fillStyle = '#0d0e10'; g.beginPath(); g.arc(c, c, R, 0, 7); g.fill();
  const at = (v, rad) => { const p = (-135 + 270 * v / 15) * Math.PI / 180; return [c + rad * Math.sin(p), c - rad * Math.cos(p)]; };
  g.lineWidth = 34; g.strokeStyle = '#4b4f55'; g.beginPath();
  g.arc(c, c, 175, (-135 + 270 * 7.5 / 15 - 90) * Math.PI / 180, (-135 + 270 * 11.5 / 15 - 90) * Math.PI / 180); g.stroke();
  g.strokeStyle = '#eee'; g.fillStyle = '#eee';
  for (let v = 0; v <= 15; v += 0.5) {
    const big = v % 3 === 0; const [x1, y1] = at(v, 205), [x2, y2] = at(v, big ? 170 : 188);
    g.lineWidth = big ? 6 : 3; g.beginPath(); g.moveTo(x1, y1); g.lineTo(x2, y2); g.stroke();
    if (big) { const [tx, ty] = at(v, 130); g.font = 'bold 40px Helvetica, Arial'; g.textAlign = 'center'; g.textBaseline = 'middle'; g.fillText(v, tx, ty); }
  }
  g.font = 'bold 22px Helvetica, Arial'; g.textAlign = 'center'; g.fillStyle = '#aaa';
  g.fillText('ESPRESSO RANGE', c, c + 120); g.fillText('BAR', c, c + 70);
});
const logoTex = canvasTex(512, 96, (g, w, h) => {
  g.clearRect(0, 0, w, h); g.font = 'italic bold 64px Georgia, serif'; g.textAlign = 'center'; g.textBaseline = 'middle';
  g.fillStyle = 'rgba(70,72,76,0.85)'; g.fillText('Breville', w / 2, h / 2);
});

// ---------- materials ----------
const mat = {
  shell: new THREE.MeshPhysicalMaterial({ color: 0xd4d6d9, metalness: 1, roughness: 0.42, roughnessMap: brushed, clearcoat: 0.15, clearcoatRoughness: 0.3, side: THREE.DoubleSide }),
  steel: new THREE.MeshPhysicalMaterial({ color: 0xd0d3d6, metalness: 1, roughness: 0.35, roughnessMap: brushed }),
  chrome: new THREE.MeshStandardMaterial({ color: 0xeeeeee, metalness: 1, roughness: 0.1 }),
  black: new THREE.MeshStandardMaterial({ color: 0x141517, metalness: 0.1, roughness: 0.45 }),
  rubber: new THREE.MeshStandardMaterial({ color: 0x0c0c0d, roughness: 0.85 }),
  grille: new THREE.MeshStandardMaterial({ map: grilleTex, metalness: 0.4, roughness: 0.5 }),
  clear: new THREE.MeshPhysicalMaterial({ color: 0xc9d6de, metalness: 0, roughness: 0.05, transparent: true, opacity: 0.38, depthWrite: false, side: THREE.DoubleSide }),
  smoke: new THREE.MeshPhysicalMaterial({ color: 0x2a2c30, metalness: 0, roughness: 0.15, transparent: true, opacity: 0.85 }),
  water: new THREE.MeshPhysicalMaterial({ color: 0x3f95e0, roughness: 0.1, transparent: true, opacity: 0.5, depthWrite: false }),
  tube: new THREE.MeshPhysicalMaterial({ color: 0xcfe3f0, roughness: 0.2, transparent: true, opacity: 0.3, depthWrite: false }),
  brass: new THREE.MeshStandardMaterial({ color: 0xc9a25a, metalness: 1, roughness: 0.3 }),
  alu: new THREE.MeshStandardMaterial({ color: 0xb8bcc2, metalness: 0.9, roughness: 0.45, transparent: true, opacity: 0.35, depthWrite: false }),
  coil: new THREE.MeshStandardMaterial({ color: 0xc6c9cc, metalness: 0.9, roughness: 0.3, emissive: 0xff4a10, emissiveIntensity: 0, transparent: true, opacity: 0.55, depthWrite: false }),
  pump: new THREE.MeshStandardMaterial({ color: 0x23262b, metalness: 0.3, roughness: 0.5 }),
  copperWire: new THREE.MeshStandardMaterial({ color: 0xb4632d, metalness: 1, roughness: 0.35 }),
  ceramic: new THREE.MeshPhysicalMaterial({ color: 0xf4f1ea, roughness: 0.25, clearcoat: 0.8 }),
  coffee: new THREE.MeshStandardMaterial({ color: 0x3a1d0c, roughness: 0.3 }),
  crema: new THREE.MeshStandardMaterial({ color: 0xb07a45, roughness: 0.55 }),
  grounds: new THREE.MeshStandardMaterial({ color: 0x5a3b22, roughness: 0.95 }),
  bean: new THREE.MeshStandardMaterial({ color: 0x3d2414, roughness: 0.55 }),
  burr: new THREE.MeshStandardMaterial({ color: 0x9da2a8, metalness: 1, roughness: 0.28, flatShading: true }),
  stream: new THREE.MeshStandardMaterial({ color: 0x6b3510, roughness: 0.2, transparent: true, opacity: 0.92 }),
  label: null,
};
// group head + portafilter metal get their own (ghostable) copy for the puck cutaway
mat.pfSteel = mat.steel.clone();
mat.groupSteel = mat.chrome.clone();

const machine = new THREE.Group(); machine.name = 'BaristaExpress_BES870'; scene.add(machine);
function add(name, geo, material, x = 0, y = 0, z = 0, parent = machine) {
  const m = new THREE.Mesh(geo, material); m.name = name; m.position.set(x, y, z);
  m.castShadow = m.receiveShadow = true; parent.add(m); return m;
}
const cyl = (r, h, s = 48, r2 = r) => new THREE.CylinderGeometry(r, r2, h, s);
const xAxis = g => g.rotateZ(Math.PI / 2), zAxis = g => g.rotateX(Math.PI / 2);

// Box with rounded vertical edges (the BES870 body), base at y = 0, centred in x/z.
function rprism(w, d, h, r, bev = 0.0025) {
  const s = new THREE.Shape(), x = w / 2 - bev, y = d / 2 - bev, rr = r - bev;
  s.moveTo(-x + rr, -y); s.lineTo(x - rr, -y); s.absarc(x - rr, -y + rr, rr, -Math.PI / 2, 0);
  s.lineTo(x, y - rr); s.absarc(x - rr, y - rr, rr, 0, Math.PI / 2);
  s.lineTo(-x + rr, y); s.absarc(-x + rr, y - rr, rr, Math.PI / 2, Math.PI);
  s.lineTo(-x, -y + rr); s.absarc(-x + rr, -y + rr, rr, Math.PI, 1.5 * Math.PI);
  const g = new THREE.ExtrudeGeometry(s, { depth: h - 2 * bev, bevelEnabled: true, bevelThickness: bev, bevelSize: bev, bevelSegments: 3, curveSegments: 12 });
  g.rotateX(-Math.PI / 2); g.translate(0, bev, 0);
  return g;
}

// ================= MACHINE BODY (338 W x 313 D x 407 H) =================
const W = 0.338, D = 0.313, ZF = D / 2, ZB = -D / 2;
const Y_BASE = 0.065, Y_FASCIA = 0.27, Y_TOP = 0.385, H = 0.407;
const Z_COLUMN = 0.03, Z_BACK = -0.125;
const shell = [];
const sh = m => (shell.push(m), m);
sh(add('Base_DripTrayHousing', rprism(W, D + 0.012, Y_BASE, 0.03), mat.shell, 0, 0, 0.006));
sh(add('Body_LowerColumn', rprism(W, Z_COLUMN - Z_BACK, Y_FASCIA - Y_BASE, 0.03), mat.shell, 0, Y_BASE, (Z_COLUMN + Z_BACK) / 2));
sh(add('Body_UpperHead_ControlFascia', rprism(W, ZF - Z_BACK, Y_TOP - Y_FASCIA, 0.035), mat.shell, 0, Y_FASCIA, (ZF + Z_BACK) / 2));
sh(add('CupWarmingTray', rprism(W - 0.01, ZF - Z_BACK - 0.01, H - Y_TOP, 0.03), mat.shell, 0, Y_TOP, (ZF + Z_BACK) / 2));
add('CupWarmingTray_Rail', new THREE.BoxGeometry(0.15, 0.006, 0.006), mat.chrome, 0.07, H + 0.003, ZF - 0.02);
add('CupWarmingTray_RailBack', new THREE.BoxGeometry(0.15, 0.006, 0.006), mat.chrome, 0.07, H + 0.003, Z_BACK + 0.02);
add('DripTray_Grille', new THREE.BoxGeometry(W - 0.03, 0.004, ZF - Z_COLUMN - 0.004), mat.grille, 0, Y_BASE + 0.002, (ZF + Z_COLUMN) / 2 + 0.004);
add('DripTray_EmptyMeIndicator', cyl(0.007, 0.004, 24), new THREE.MeshStandardMaterial({ color: 0xc23a2a, roughness: 0.4 }), 0.125, Y_BASE + 0.004, ZF - 0.01);
add('StorageTray_Front', new THREE.BoxGeometry(W - 0.07, 0.022, 0.004), mat.black, 0, 0.03, ZF + 0.008);
for (const [n, x] of [['Foot_L', -0.13], ['Foot_R', 0.13]]) add(n, new THREE.BoxGeometry(0.05, 0.006, 0.25), mat.rubber, x, -0.002, 0);
const logo = add('Logo_Breville', new THREE.PlaneGeometry(0.075, 0.014), new THREE.MeshBasicMaterial({ map: logoTex, transparent: true }), 0, 0.368, ZF + 0.0015);
logo.castShadow = false;

// Removable 2 L water tank — clear, at the back
const tank = new THREE.Group(); tank.name = 'WaterTank_2L'; machine.add(tank);
add('WaterTank_Shell', new THREE.BoxGeometry(0.28, 0.32, 0.032), mat.clear, 0, 0.075 + 0.16, -0.141, tank).castShadow = false;
const tankWater = add('WaterTank_Water', new THREE.BoxGeometry(0.27, 0.24, 0.026), mat.water, 0, 0.08 + 0.12, -0.141, tank);
tankWater.castShadow = false;
add('WaterTank_Handle', new THREE.BoxGeometry(0.12, 0.016, 0.03), mat.black, 0, 0.402, -0.141, tank);
add('WaterTank_Filter', cyl(0.012, 0.07, 24), new THREE.MeshStandardMaterial({ color: 0x2b2f36, roughness: 0.6 }), 0.0, 0.13, -0.141, tank);

// ---------- front control panel ----------
const gaugeG = new THREE.Group(); gaugeG.name = 'PressureGauge'; gaugeG.position.set(0, 0.322, ZF); machine.add(gaugeG);
add('PressureGauge_Bezel', new THREE.TorusGeometry(0.034, 0.005, 16, 64), mat.chrome, 0, 0, 0.003, gaugeG);
add('PressureGauge_Face', new THREE.CircleGeometry(0.033, 64), new THREE.MeshStandardMaterial({ map: gaugeTex, roughness: 0.5 }), 0, 0, 0.002, gaugeG);
const needle = new THREE.Group(); needle.name = 'PressureGauge_Needle'; needle.position.z = 0.004; gaugeG.add(needle);
add('PressureGauge_NeedleBlade', new THREE.BoxGeometry(0.0022, 0.03, 0.001), new THREE.MeshStandardMaterial({ color: 0xe8442e, roughness: 0.4, emissive: 0x401008 }), 0, 0.011, 0, needle);
add('PressureGauge_Hub', cyl(0.004, 0.003, 24), mat.chrome, 0, 0, 0.001, needle).rotation.x = Math.PI / 2;
add('PressureGauge_Glass', new THREE.CircleGeometry(0.034, 64), new THREE.MeshPhysicalMaterial({ color: 0xffffff, roughness: 0.02, transparent: true, opacity: 0.12, depthWrite: false }), 0, 0, 0.007, gaugeG).castShadow = false;
function button(name, x, r = 0.0115, y = 0.335) {
  add(name + '_Ring', zAxis(cyl(r + 0.002, 0.004, 40)), mat.chrome, x, y, ZF + 0.002);
  add(name, zAxis(cyl(r, 0.008, 40)), mat.steel, x, y, ZF + 0.004);
}
button('Button_Power', -0.125); button('Dial_GrindAmount', -0.09, 0.014); button('Button_FilterSize', -0.055);
button('Button_Program', 0.06); button('Button_1Cup', 0.095); button('Button_2Cup', 0.13);
add('Dial_GrindAmount_Pointer', new THREE.BoxGeometry(0.002, 0.01, 0.002), mat.black, -0.09, 0.341, ZF + 0.009);
for (const [n, x] of [['Light_SingleFilter', -0.064], ['Light_DoubleFilter', -0.046], ['Light_CleanDescale', 0.05], ['Light_SteamHotWater', 0.075]])
  add(n, zAxis(cyl(0.0025, 0.003, 16)), new THREE.MeshStandardMaterial({ color: 0x333, emissive: n.includes('Filter') && x > -0.05 ? 0xff6b2a : 0x000000, emissiveIntensity: 1.5 }), x, 0.303, ZF + 0.002);
// Side dials
add('Dial_GrindSize_LeftSide', xAxis(cyl(0.022, 0.016, 48)), mat.steel, -W / 2 - 0.008, 0.33, 0.03);
add('Dial_GrindSize_Grip', xAxis(cyl(0.023, 0.006, 24)), mat.black, -W / 2 - 0.012, 0.33, 0.03);
add('Dial_SteamHotWater_RightSide', xAxis(cyl(0.022, 0.016, 48)), mat.steel, W / 2 + 0.008, 0.33, 0.03);
add('Dial_SteamHotWater_Grip', xAxis(cyl(0.023, 0.006, 24)), mat.black, W / 2 + 0.012, 0.33, 0.03);

// ---------- grind outlet, cradle, tamper (front left) ----------
const GX = -0.07, GZ = 0.10; // grinder axis x / cradle z
add('GrindOutlet', cyl(0.016, 0.022, 32, 0.012), mat.black, GX, Y_FASCIA - 0.011, GZ);
add('GrindOutlet_Shroud', new THREE.BoxGeometry(0.075, 0.012, 0.05), mat.steel, GX, Y_FASCIA - 0.006, GZ - 0.01);
const cradle = new THREE.Group(); cradle.name = 'GrindingCradle_HandsFree'; machine.add(cradle);
for (const s of [-1, 1]) add('GrindingCradle_Prong' + (s < 0 ? 'L' : 'R'), new THREE.BoxGeometry(0.012, 0.016, 0.1), mat.black, GX + s * 0.026, 0.167, Z_COLUMN + 0.05, cradle);
add('GrindingCradle_Back', new THREE.BoxGeometry(0.075, 0.05, 0.016), mat.black, GX, 0.17, Z_COLUMN + 0.006, cradle);
add('GrindingActivationSwitch', new THREE.BoxGeometry(0.02, 0.012, 0.01), new THREE.MeshStandardMaterial({ color: 0x2a2c30, roughness: 0.3 }), GX, 0.19, Z_COLUMN + 0.008, cradle);
add('Tamper_MagneticHolder', cyl(0.019, 0.012, 32), mat.black, -0.14, Y_FASCIA - 0.006, 0.115);
const tamper = new THREE.Group(); tamper.name = 'Tamper_Integrated54mm'; machine.add(tamper);
add('Tamper_Base54mm', cyl(0.0265, 0.012, 48), mat.steel, 0, 0.006, 0, tamper);
add('Tamper_Neck', cyl(0.008, 0.012, 24), mat.chrome, 0, 0.018, 0, tamper);
add('Tamper_Handle', cyl(0.015, 0.03, 32, 0.017), mat.black, 0, 0.038, 0, tamper);

// ---------- group head, hot water outlet, steam wand (front right) ----------
const PX = 0.06, PZ = 0.09; // group head axis
const groupHead = new THREE.Group(); groupHead.name = 'GroupHead'; groupHead.position.set(PX, Y_FASCIA, PZ); machine.add(groupHead);
add('GroupHead_Collar', cyl(0.042, 0.02, 48), mat.groupSteel, 0, -0.01, 0, groupHead);
add('GroupHead_BayonetRing', cyl(0.038, 0.014, 48), mat.groupSteel, 0, -0.027, 0, groupHead);
add('GroupHead_ShowerScreen', cyl(0.028, 0.002, 48), new THREE.MeshStandardMaterial({ color: 0x9a9ea3, metalness: 1, roughness: 0.4 }), 0, -0.034, 0, groupHead);
add('GroupHead_Gasket', new THREE.TorusGeometry(0.03, 0.002, 8, 48).rotateX(Math.PI / 2), mat.rubber, 0, -0.033, 0, groupHead);
add('HotWaterOutlet', cyl(0.004, 0.03, 16), mat.chrome, 0.122, Y_FASCIA - 0.015, 0.125);
const wandCurve = new THREE.CatmullRomCurve3([V(0.152, 0.27, 0.12), V(0.153, 0.25, 0.128), V(0.172, 0.228, 0.14), V(0.18, 0.19, 0.142), V(0.179, 0.105, 0.14)]);
add('SteamWand_360Swivel', new THREE.TubeGeometry(wandCurve, 60, 0.0045, 16), mat.chrome);
add('SteamWand_Grip', cyl(0.008, 0.03, 24), mat.black, 0.166, 0.238, 0.135).rotation.z = 0.8;
add('SteamWand_Tip', cyl(0.0055, 0.012, 16), mat.chrome, 0.179, 0.1, 0.14);

// ---------- bean hopper + conical burr grinder (top left) ----------
const HZ = 0.03;
const hopper = new THREE.Group(); hopper.name = 'BeanHopper_250g'; hopper.position.set(GX, H, HZ); machine.add(hopper);
const hopperPts = [[0.03, 0], [0.05, 0.012], [0.056, 0.03], [0.062, 0.115], [0.064, 0.125]].map(([r, y]) => new THREE.Vector2(r, y));
add('BeanHopper_ClearBody', new THREE.LatheGeometry(hopperPts, 64), mat.clear, 0, 0, 0, hopper).castShadow = false;
add('BeanHopper_LockingCollar', cyl(0.06, 0.014, 64, 0.064), mat.black, 0, 0.007, 0, hopper);
add('BeanHopper_Lid', cyl(0.067, 0.016, 64), mat.smoke, 0, 0.132, 0, hopper);
add('BeanHopper_LidKnob', cyl(0.012, 0.012, 32), mat.black, 0, 0.145, 0, hopper);
// beans resting in the hopper
const beanGeo = new THREE.SphereGeometry(0.0055, 10, 8).scale(1, 0.68, 0.8);
const pile = new THREE.InstancedMesh(beanGeo, mat.bean, 420); pile.name = 'Beans_InHopper'; hopper.add(pile);
{
  const r = rng(21), m = new THREE.Matrix4(), q = new THREE.Quaternion(), e = new THREE.Euler();
  for (let i = 0; i < pile.count; i++) {
    const y = 0.016 + r() * 0.095, rad = Math.min(0.05, 0.03 + y * 0.5) * Math.sqrt(r()), a = r() * 6.28;
    q.setFromEuler(e.set(r() * 6, r() * 6, r() * 6));
    pile.setMatrixAt(i, m.compose(V(Math.cos(a) * rad, y, Math.sin(a) * rad), q, V(1, 1, 1)));
  }
}
const grinder = new THREE.Group(); grinder.name = 'ConicalBurrGrinder'; grinder.position.set(GX, 0.345, HZ); machine.add(grinder);
add('Grinder_Throat', cyl(0.03, 0.03, 48, 0.024).translate(0, 0.045, 0), mat.tube, 0, 0, 0, grinder).castShadow = false;
const outerBurr = new THREE.LatheGeometry([[0.04, 0], [0.04, 0.032], [0.022, 0.032], [0.028, 0.0]].map(([r, y]) => new THREE.Vector2(r, y)), 48);
add('Grinder_OuterRingBurr', outerBurr, mat.burr, 0, 0, 0, grinder);
const innerBurrGeo = new THREE.CylinderGeometry(0.009, 0.026, 0.034, 18, 4);
{ const p = innerBurrGeo.attributes.position; for (let i = 0; i < p.count; i++) { const a = Math.atan2(p.getZ(i), p.getX(i)), k = 1 + 0.12 * Math.sign(Math.sin(a * 9 + p.getY(i) * 120)); p.setX(i, p.getX(i) * k); p.setZ(i, p.getZ(i) * k); } innerBurrGeo.computeVertexNormals(); }
const innerBurr = add('Grinder_InnerConicalBurr', innerBurrGeo, mat.burr, 0, 0.016, 0, grinder);
add('Grinder_MotorShaft', cyl(0.004, 0.03, 16), mat.chrome, 0, -0.012, 0, grinder);
add('Grinder_Motor', cyl(0.026, 0.035, 32), mat.pump, 0, -0.04, -0.06, grinder);
const chuteCurve = new THREE.CatmullRomCurve3([V(GX + 0.025, 0.348, HZ), V(GX + 0.01, 0.335, HZ + 0.04), V(GX, 0.3, GZ - 0.015), V(GX, Y_FASCIA - 0.01, GZ)]);
add('Grinder_DischargeChute', new THREE.TubeGeometry(chuteCurve, 40, 0.009, 16), mat.tube).castShadow = false;
const beansFalling = new THREE.InstancedMesh(beanGeo, mat.bean, 26); beansFalling.name = 'Beans_Falling'; machine.add(beansFalling);
const grounds = new THREE.InstancedMesh(new THREE.IcosahedronGeometry(0.0016, 0), mat.grounds, 260); grounds.name = 'Grounds_Particles'; machine.add(grounds);

// ---------- portafilter (54 mm, two spouts) ----------
const pf = new THREE.Group(); pf.name = 'Portafilter_54mm'; machine.add(pf);
const basketPts = [[0.0, -0.03], [0.026, -0.03], [0.029, -0.022], [0.0295, -0.002], [0.034, 0], [0.034, 0.003], [0.0285, 0.003], [0.0275, -0.004], [0.0265, -0.026], [0.0, -0.026]].map(([r, y]) => new THREE.Vector2(r, y));
add('Portafilter_BasketAndBody', new THREE.LatheGeometry(basketPts, 64), mat.pfSteel, 0, 0, 0, pf).material.side = THREE.DoubleSide;
for (const s of [-1, 1]) add('Portafilter_Lug' + (s < 0 ? 'L' : 'R'), new THREE.BoxGeometry(0.012, 0.005, 0.008), mat.pfSteel, s * 0.037, -0.002, 0, pf);
const handle = new THREE.Group(); handle.position.set(0, -0.012, 0.03); handle.rotation.x = 0.14; pf.add(handle);
add('Portafilter_Neck', zAxis(cyl(0.007, 0.03, 24, 0.009)).translate(0, 0, 0.015), mat.pfSteel, 0, 0, 0, handle);
add('Portafilter_Handle', zAxis(cyl(0.012, 0.09, 32, 0.0105)).translate(0, 0, 0.074), mat.black, 0, 0, 0, handle);
add('Portafilter_SpoutBlock', new THREE.BoxGeometry(0.034, 0.01, 0.014), mat.pfSteel, 0, -0.035, 0, pf);
for (const s of [-1, 1]) add('Portafilter_Spout' + (s < 0 ? 'L' : 'R'), cyl(0.003, 0.016, 16, 0.004), mat.pfSteel, s * 0.012, -0.046, 0, pf);
const groundsCyl = add('Portafilter_Grounds', cyl(0.0263, 1, 48), mat.grounds.clone(), 0, 0, 0, pf);
const groundsCone = add('Portafilter_GroundsMound', new THREE.ConeGeometry(0.0263, 1, 48), mat.grounds, 0, 0, 0, pf);
const soakWater = add('Puck_PreinfusionWater', cyl(0.0262, 0.003, 48), mat.water.clone(), 0, 0, 0, pf);
soakWater.castShadow = false;

// ---------- water path: tank -> 15 bar pump -> thermocoil -> group head ----------
const COIL = V(0.06, 0.315, -0.02), COIL_R = 0.017, COIL_LEN = 0.07, TURNS = 4;
const helix = [];
for (let i = 0; i <= 96; i++) { const a = i / 96, ang = a * TURNS * 2 * Math.PI; helix.push(V(COIL.x + COIL_LEN / 2 - a * COIL_LEN, COIL.y + COIL_R * Math.cos(ang), COIL.z + COIL_R * Math.sin(ang))); }
const before = [V(0, 0.082, -0.138), V(0, 0.085, -0.105), V(0.02, 0.105, -0.07), V(0.03, 0.11, -0.06), V(0.08, 0.11, -0.06), V(0.13, 0.11, -0.06), V(0.15, 0.14, -0.058), V(0.15, 0.24, -0.05), V(0.13, 0.31, -0.03)];
const after = [V(0.012, 0.325, -0.01), V(0.02, 0.3, 0.04), V(0.055, 0.282, 0.075), V(PX, Y_FASCIA - 0.008, PZ), V(PX, Y_FASCIA - 0.03, PZ)];
const pathPts = [...before, ...helix, ...after];
const waterCurve = new THREE.CatmullRomCurve3(pathPts, false, 'centripetal');
const polyLen = pts => pts.reduce((s, p, i) => i ? s + p.distanceTo(pts[i - 1]) : 0, 0);
const totalLen = polyLen(pathPts);
const U_PUMP_OUT = polyLen(before.slice(0, 6)) / totalLen;
const U_COIL0 = polyLen([...before, helix[0]]) / totalLen, U_COIL1 = polyLen([...before, ...helix]) / totalLen;
add('WaterLine_Tubing', new THREE.TubeGeometry(waterCurve, 600, 0.0042, 12), mat.tube).castShadow = false;
const pump = new THREE.Group(); pump.name = 'VibratoryPump_15bar'; pump.position.set(0.08, 0.11, -0.06); machine.add(pump);
add('Pump_Body', xAxis(cyl(0.017, 0.05, 32)), mat.pump, 0, 0, 0, pump);
add('Pump_Coil', xAxis(cyl(0.02, 0.03, 32)), mat.copperWire, 0, 0, 0, pump);
add('Pump_InletFitting', xAxis(cyl(0.007, 0.014, 16)), mat.brass, -0.031, 0, 0, pump);
add('Pump_OutletFitting', xAxis(cyl(0.007, 0.014, 16)), mat.brass, 0.031, 0, 0, pump);
add('OverPressureValve', cyl(0.007, 0.02, 16), mat.brass, 0.15, 0.17, -0.058);
const thermo = new THREE.Group(); thermo.name = 'Thermocoil'; machine.add(thermo);
add('Thermocoil_AluminiumBlock', new THREE.BoxGeometry(COIL_LEN + 0.016, 0.052, 0.052), mat.alu, COIL.x, COIL.y, COIL.z, thermo).castShadow = false;
add('Thermocoil_SteelTube', new THREE.TubeGeometry(new THREE.CatmullRomCurve3(helix), 300, 0.0048, 12), mat.coil, 0, 0, 0, thermo).castShadow = false;
add('Thermocoil_HeaterLeads', new THREE.BoxGeometry(0.004, 0.012, 0.004), mat.brass, COIL.x - 0.02, COIL.y + 0.032, COIL.z, thermo);
add('Thermocoil_PIDSensor', new THREE.BoxGeometry(0.008, 0.008, 0.008), mat.black, COIL.x + 0.02, COIL.y + 0.03, COIL.z, thermo);
const heatLight = new THREE.PointLight(0xff6a20, 0, 0.35, 2); heatLight.position.copy(COIL); machine.add(heatLight);
add('GaugeLine', new THREE.TubeGeometry(new THREE.CatmullRomCurve3([V(0.03, 0.29, 0.06), V(0.01, 0.305, 0.11), V(0, 0.322, 0.14)]), 30, 0.0022, 8), mat.copperWire);
const waterDrops = new THREE.InstancedMesh(new THREE.SphereGeometry(0.005, 10, 8), new THREE.MeshBasicMaterial({ color: 0xffffff }), 170);
waterDrops.name = 'Water_FlowParticles'; machine.add(waterDrops);
waterDrops.setColorAt(0, new THREE.Color());

// ---------- cup + streams ----------
const CUP_Y = Y_BASE + 0.004;
const cup = new THREE.Group(); cup.name = 'EspressoCup'; cup.position.set(PX, CUP_Y, PZ); machine.add(cup);
add('Cup_Saucer', new THREE.LatheGeometry([[0, 0], [0.05, 0.002], [0.056, 0.008], [0.054, 0.009], [0.046, 0.004], [0, 0.004]].map(([r, y]) => new THREE.Vector2(r, y)), 48), mat.ceramic, 0, 0, 0, cup);
add('Cup_Body', new THREE.LatheGeometry([[0, 0.006], [0.024, 0.006], [0.031, 0.02], [0.034, 0.064], [0.0315, 0.064], [0.029, 0.022], [0.022, 0.01], [0, 0.01]].map(([r, y]) => new THREE.Vector2(r, y)), 48), mat.ceramic, 0, 0, 0, cup).material.side = THREE.DoubleSide;
add('Cup_Handle', new THREE.TorusGeometry(0.012, 0.0035, 12, 24, Math.PI * 1.3).rotateZ(-Math.PI * 0.65), mat.ceramic, 0.036, 0.04, 0, cup);
const cupCoffee = add('Cup_Coffee', cyl(0.03, 1, 48, 0.023), mat.coffee, 0, 0, 0, cup);
const cupCrema = add('Cup_Crema', cyl(0.0305, 0.002, 48), mat.crema, 0, 0, 0, cup);
const streams = [-1, 1].map(s => add('EspressoStream' + (s < 0 ? 'L' : 'R'), cyl(0.0019, 1, 12, 0.0014), mat.stream, PX + s * 0.012, 0, PZ));

// ================= KITCHEN =================
const room = new THREE.Group(); room.name = 'Kitchen'; scene.add(room);
const counterMat = new THREE.MeshPhysicalMaterial({ map: wood, roughness: 0.45, clearcoat: 0.35, clearcoatRoughness: 0.4 });
const counter = add('Counter_ButcherBlock', new THREE.BoxGeometry(2.6, 0.045, 0.78), counterMat, 0, -0.0225, -0.03, room);
wood.repeat.set(1.3, 1);
add('Counter_Cabinets', new THREE.BoxGeometry(2.6, 0.9, 0.7), new THREE.MeshStandardMaterial({ color: 0x2f3b36, roughness: 0.6 }), 0, -0.495, -0.06, room);
const wall = add('Wall_SubwayTile', new THREE.PlaneGeometry(4, 2.4), new THREE.MeshStandardMaterial({ map: tiles, roughness: 0.25 }), 0, 1.0, -0.42, room);
add('Wall_Shelf', new THREE.BoxGeometry(1.4, 0.025, 0.16), new THREE.MeshStandardMaterial({ map: wood, roughness: 0.6 }), 0.1, 0.66, -0.34, room);
const glass = new THREE.MeshPhysicalMaterial({ color: 0xeef4f2, roughness: 0.05, transparent: true, opacity: 0.25, depthWrite: false });
[[-0.38, 0.11], [-0.22, 0.09], [0.3, 0.13], [0.46, 0.1]].forEach(([x, h], i) => {
  add('Shelf_Jar' + i, cyl(0.04, h, 32), glass, x, 0.6725 + h / 2, -0.33, room).castShadow = false;
  add('Shelf_JarContents' + i, cyl(0.037, h * 0.6, 32), new THREE.MeshStandardMaterial({ color: [0x3d2414, 0xd8c7a3, 0x6b4a2a, 0x2d1b0f][i], roughness: 0.9 }), x, 0.6725 + h * 0.3 + 0.002, -0.33, room);
  add('Shelf_JarLid' + i, cyl(0.041, 0.015, 32), mat.black, x, 0.6725 + h + 0.007, -0.33, room);
});
for (let i = 0; i < 3; i++) add('Shelf_Cup' + i, new THREE.LatheGeometry([[0, 0], [0.03, 0], [0.036, 0.07], [0.033, 0.07], [0, 0.004]].map(([r, y]) => new THREE.Vector2(r, y)), 32), mat.ceramic, -0.02 + i * 0.09, 0.6725, -0.32, room);
// milk jug, bean jar, knock box, plant
add('MilkJug', new THREE.LatheGeometry([[0, 0], [0.042, 0], [0.045, 0.06], [0.038, 0.11], [0.036, 0.11]].map(([r, y]) => new THREE.Vector2(r, y)), 48), mat.chrome, 0.42, 0, 0.16, room).material = mat.steel;
add('MilkJug_Handle', new THREE.TorusGeometry(0.03, 0.005, 10, 24, Math.PI).rotateZ(-Math.PI / 2), mat.steel, 0.465, 0.055, 0.16, room);
add('BeanJar', cyl(0.05, 0.16, 48), glass, -0.33, 0.08, -0.17, room).castShadow = false;
add('BeanJar_Beans', cyl(0.047, 0.11, 48), mat.bean, -0.33, 0.056, -0.17, room);
add('BeanJar_Lid', cyl(0.052, 0.02, 48), new THREE.MeshStandardMaterial({ map: wood, roughness: 0.6 }), -0.33, 0.17, -0.17, room);
add('KnockBox', rprism(0.12, 0.1, 0.09, 0.02), mat.rubber, -0.47, 0, 0.0, room);
add('KnockBox_Bar', xAxis(cyl(0.006, 0.12, 16)), mat.chrome, -0.47, 0.075, 0.0, room);
add('Plant_Pot', cyl(0.07, 0.13, 48, 0.055), new THREE.MeshStandardMaterial({ color: 0xc46c4a, roughness: 0.8 }), 0.55, 0.065, -0.2, room);
{
  const r = rng(5), leafMat = new THREE.MeshStandardMaterial({ color: 0x3f7a3a, roughness: 0.6, side: THREE.DoubleSide });
  for (let i = 0; i < 16; i++) {
    const l = add('Plant_Leaf' + i, new THREE.SphereGeometry(0.05, 12, 8).scale(0.35, 1, 0.08).translate(0, 0.05, 0), leafMat, 0.55, 0.12, -0.2, room);
    l.rotation.set((r() - 0.5) * 1.4, r() * 6.28, (r() - 0.5) * 1.4);
  }
}
add('Window_Glow', new THREE.PlaneGeometry(0.9, 1.0), new THREE.MeshBasicMaterial({ color: 0xfff1d8 }), -1.25, 0.75, -0.41, room).castShadow = false;
add('Floor', new THREE.PlaneGeometry(6, 6).rotateX(-Math.PI / 2), new THREE.MeshStandardMaterial({ color: 0x5b4636, roughness: 0.8 }), 0, -0.95, 0, room);

// ---------- lights ----------
scene.add(new THREE.HemisphereLight(0xfff4e6, 0x3a2c22, 0.55));
const key = new THREE.DirectionalLight(0xfff0dc, 2.6); key.position.set(-1.1, 1.8, 1.4);
key.castShadow = true; key.shadow.mapSize.set(2048, 2048); key.shadow.bias = -0.0004; key.shadow.normalBias = 0.01;
Object.assign(key.shadow.camera, { left: -0.8, right: 0.8, top: 0.8, bottom: -0.8, near: 0.5, far: 5 }); scene.add(key);
const rim = new THREE.DirectionalLight(0xcfe0ff, 1.2); rim.position.set(1.2, 1.0, -0.8); scene.add(rim);
const fill = new THREE.DirectionalLight(0xffe2c4, 0.6); fill.position.set(1.0, 0.6, 1.6); scene.add(fill);

// ---------- labels (canvas text sprites) ----------
function label(text, pos, h) {
  const tex = canvasTex(1024, 128, (g, w, hh) => {
    g.font = '600 64px Helvetica Neue, Helvetica, Arial'; const tw = g.measureText(text).width + 80;
    g.fillStyle = 'rgba(16,18,22,0.78)'; g.beginPath(); g.roundRect((w - tw) / 2, 8, tw, hh - 16, 56); g.fill();
    g.fillStyle = '#f6efe6'; g.textAlign = 'center'; g.textBaseline = 'middle'; g.fillText(text, w / 2, hh / 2 + 2);
  });
  const s = new THREE.Sprite(new THREE.SpriteMaterial({ map: tex, depthTest: false, transparent: true }));
  s.name = 'Label_' + text; s.position.copy(pos); s.scale.set(h * 8, h, 1); s.renderOrder = 999; scene.add(s); return s;
}
const labels = [
  [label('Bean hopper', V(GX, 0.565, HZ + 0.02), 0.022), 5.6, 10.5],
  [label('Conical burrs', V(GX - 0.07, 0.335, HZ + 0.08), 0.022), 6.3, 10.5],
  [label('Grinding cradle · 18 g', V(GX + 0.04, 0.135, GZ + 0.07), 0.016), 12.0, 16.4],
  [label('54 mm tamper', V(-0.09, 0.30, 0.22), 0.017), 17.3, 19.5],
  [label('Group head', V(PX, 0.30, PZ + 0.1), 0.017), 20.2, 21.8],
  [label('2 L water tank', V(0.0, 0.44, -0.15), 0.026), 22.6, 25.9],
  [label('15-bar pump', V(0.1, 0.06, -0.02), 0.026), 23.4, 25.9],
  [label('Thermocoil · 93 °C', V(COIL.x, 0.40, COIL.z + 0.02), 0.024), 27.0, 31.9],
  [label('Low-pressure pre-infusion', V(0.045, 0.18, 0.14), 0.016), 32.7, 35.7],
  [label('9 bar', V(0.0, 0.272, ZF + 0.02), 0.014), 37.6, 39.7],
];

// ================= ANIMATION =================
const m4 = new THREE.Matrix4(), q0 = new THREE.Quaternion(), zero = V(0, 0, 0), one = V(1, 1, 1), tmp = V(0, 0, 0), col = new THREE.Color();
const hide = (im, i) => im.setMatrixAt(i, m4.makeScale(0, 0, 0));

// camera: [time, pos xyz, look-at xyz]
const camKeys = [
  [0.0, 0.62, 0.44, 1.30, 0.0, 0.26, 0.0],
  [4.9, 0.30, 0.38, 1.12, 0.0, 0.27, 0.0],
  [5.9, -0.40, 0.60, 0.44, GX, 0.39, HZ],
  [10.4, -0.32, 0.55, 0.37, GX, 0.385, HZ],
  [11.3, -0.30, 0.31, 0.52, GX, 0.22, GZ + 0.02],
  [16.3, -0.25, 0.29, 0.45, GX, 0.22, GZ + 0.02],
  [17.2, -0.24, 0.36, 0.50, -0.08, 0.23, 0.17],
  [19.5, -0.21, 0.35, 0.46, -0.08, 0.23, 0.17],
  [20.2, 0.30, 0.29, 0.56, 0.03, 0.22, 0.12],
  [21.9, 0.26, 0.28, 0.50, 0.04, 0.22, 0.12],
  [22.9, 0.40, 0.78, 0.50, 0.04, 0.15, -0.07],
  [25.9, 0.34, 0.72, 0.44, 0.04, 0.15, -0.07],
  [26.9, 0.44, 0.50, 0.34, 0.06, 0.30, -0.01],
  [31.8, 0.34, 0.45, 0.28, 0.06, 0.30, -0.01],
  [32.8, 0.17, 0.30, 0.50, 0.03, 0.27, 0.10],
  [35.8, 0.15, 0.29, 0.46, 0.03, 0.27, 0.10],
  [36.6, 0.03, 0.335, 0.43, 0.0, 0.322, ZF],
  [39.8, 0.02, 0.33, 0.36, 0.0, 0.322, ZF],
  [40.6, 0.24, 0.21, 0.48, PX, 0.15, PZ],
  [44.8, 0.20, 0.20, 0.42, PX, 0.15, PZ],
  [46.0, -0.40, 0.40, 0.98, 0.0, 0.24, 0.0],
  [49.2, -0.34, 0.38, 0.90, 0.0, 0.24, 0.0],
];
// portafilter: [time, x, y, z, rotY]
const PF_REST = [-0.27, 0.052, 0.24, -0.6];
const pfKeys = [
  [0, ...PF_REST], [9.7, ...PF_REST],
  [10.8, GX, 0.205, 0.27, 0], [11.8, GX, 0.205, GZ, 0],            // push into the cradle
  [16.9, GX, 0.205, GZ, 0], [17.4, GX, 0.205, 0.21, 0],             // slide out to tamp
  [19.9, GX, 0.205, 0.21, 0], [20.5, PX, 0.2, 0.21, -0.75],         // carry to group head, handle left (INSERT)
  [20.9, PX, 0.2, PZ, -0.75], [21.15, PX, 0.234, PZ, -0.75], [21.7, PX, 0.234, PZ, 0], // lift, twist to LOCK
];
const TAMP_HOME = [-0.14, 0.215, 0.115];
const tamperKeys = [
  [0, ...TAMP_HOME], [17.2, ...TAMP_HOME], [17.4, -0.14, 0.195, 0.115], [17.6, -0.14, 0.195, 0.21],
  [17.8, -0.14, 0.25, 0.21], [18.0, GX, 0.25, 0.21], [18.1, GX, 0.25, 0.21],
  [19.0, GX, 0.25, 0.21], [19.15, -0.14, 0.25, 0.21], [19.3, -0.14, 0.195, 0.21], [19.45, -0.14, 0.195, 0.115], [19.6, ...TAMP_HOME],
];
const pressureKeys = [[0, 0], [32.4, 0], [33.4, 2.6], [35.8, 3.0], [36.4, 3.2], [38.0, 9.0], [44.6, 9.0], [45.6, 1.0], [46.6, 0]];

function setGhost(material, g) {
  const tr = g > 0.001;
  if (material.transparent !== tr) { material.transparent = tr; material.needsUpdate = true; }
  material.opacity = 1 - 0.86 * g; material.depthWrite = g < 0.5;
}

export function setTime(t) {
  // --- cutaway amount: whole shell (grinder, water path) and group/portafilter (puck) ---
  const gShell = Math.max(win(t, 5.7, 10.5, 0.5), win(t, 22.5, 31.9, 0.5));
  const gPuck = win(t, 32.5, 35.9, 0.4) * 0.85 + win(t, 40.3, 44.7, 0.4) * 0.85;
  setGhost(mat.shell, gShell);
  for (const m of shell) m.castShadow = gShell < 0.5;
  setGhost(mat.pfSteel, gPuck); setGhost(mat.groupSteel, gPuck);
  logo.visible = gShell < 0.3;

  // --- grinder ---
  innerBurr.rotation.y = 22 * (Math.min(Math.max(t, 5.4), 16.0) - 5.4);
  const grindOn = win(t, 5.8, 10.6, 0.3), doseOn = win(t, 12.0, 15.6, 0.25);
  for (let i = 0; i < beansFalling.count; i++) {
    const ph = ((i / beansFalling.count) + t * 0.9) % 1, a = i * 2.4, r = 0.012 * ((i * 7) % 5) / 5;
    if (grindOn < 0.05) { hide(beansFalling, i); continue; }
    q0.setFromAxisAngle(V(0, 1, 0).applyAxisAngle(V(1, 0, 0), i), t * 4 + i);
    beansFalling.setMatrixAt(i, m4.compose(V(GX + Math.cos(a) * r, H + 0.012 - ph * 0.045, HZ + Math.sin(a) * r), q0, one));
  }
  beansFalling.instanceMatrix.needsUpdate = true;

  // --- dose / tamp: grounds in the basket ---
  const fill = ease(12.0, 15.8, t), press = ease(18.2, 18.85, t);
  const hc = Math.max(0.0005, lerp(0.025 * fill, 0.016, press)), hk = Math.max(0.0005, lerp(0.012 * fill, 0, press));
  groundsCyl.scale.y = hc; groundsCyl.position.y = -0.026 + hc / 2;
  groundsCone.scale.y = hk; groundsCone.position.y = -0.026 + hc + hk / 2;
  groundsCone.visible = groundsCyl.visible = fill > 0.002;
  const puckTop = -0.026 + hc + (hk > 0.001 ? hk : 0);
  // pre-infusion soak: puck darkens, water film sits on top
  const soak = ease(32.6, 35.2, t);
  groundsCyl.material.color.set(0x5a3b22).lerp(col.set(0x2a170b), soak);
  soakWater.visible = t > 32.5 && t < 44.8;
  soakWater.position.y = -0.026 + hc + 0.002; soakWater.material.opacity = 0.55 * win(t, 32.7, 44.4, 0.4);

  const [px, py, pz, pr] = track(pfKeys, t);
  pf.position.set(px, py, pz); pf.rotation.y = pr;
  let [tx, ty, tz] = track(tamperKeys, t);
  // press: tamper drops onto the mound and rides the surface down as it compacts, then lifts
  if (t > 18.0 && t < 19.0) ty = lerp(0.25, py + puckTop, ease(18.0, 18.2, t) * (1 - ease(18.85, 19.0, t)));
  tamper.position.set(tx, ty, tz);

  // grounds particles: chute (grinding) then fall into the basket (dosing)
  const outlet = V(GX, Y_FASCIA - 0.022, GZ);
  for (let i = 0; i < grounds.count; i++) {
    const ph = ((i * 0.6180339) % 1 + t * 0.7) % 1, jx = (((i * 37) % 11) / 11 - 0.5) * 0.012, jz = (((i * 53) % 13) / 13 - 0.5) * 0.012;
    if (ph < 0.6) {
      if (Math.max(grindOn, doseOn) < 0.05) { hide(grounds, i); continue; }
      chuteCurve.getPointAt(ph / 0.6, tmp); tmp.x += jx * 0.4; tmp.z += jz * 0.4;
    } else {
      if (doseOn < 0.05) { hide(grounds, i); continue; }
      const k = (ph - 0.6) / 0.4, top = py + puckTop;
      tmp.set(GX + jx * k, lerp(outlet.y, top, k * k), GZ + jz * k);
    }
    grounds.setMatrixAt(i, m4.compose(tmp, q0.identity(), one));
  }
  grounds.instanceMatrix.needsUpdate = true;

  // --- water: front of the flow advances tank -> pump -> thermocoil -> group ---
  const front = t < 22.2 ? 0 : t < 26.3 ? lerp(0, U_PUMP_OUT + 0.05, ease(22.4, 24.8, t)) : lerp(U_PUMP_OUT + 0.05, 1, ease(26.3, 31.0, t));
  const heat = ease(26.6, 29.5, t) * (1 - 0.4 * ease(32, 34, t)) * (1 - ease(45, 47, t));
  mat.coil.emissiveIntensity = 2.2 * heat; heatLight.intensity = 0.25 * heat * gShell;
  for (let i = 0; i < waterDrops.count; i++) {
    const u = ((i / waterDrops.count) + t * 0.09) % 1;
    if (u > front || gShell < 0.2) { hide(waterDrops, i); continue; }
    waterCurve.getPointAt(u, tmp);
    waterDrops.setMatrixAt(i, m4.compose(tmp, q0.identity(), one));
    const hot = u < U_COIL0 ? 0 : clamp01((u - U_COIL0) / (U_COIL1 - U_COIL0)) * heat;
    waterDrops.setColorAt(i, col.setRGB(0.15, 0.55, 1.0).lerp(new THREE.Color(1.0, 0.45, 0.15), hot));
  }
  waterDrops.instanceMatrix.needsUpdate = true; waterDrops.instanceColor.needsUpdate = true;
  pump.position.x = 0.08 + Math.sin(t * 310) * 0.0006 * win(t, 22.4, 44.8, 0.2); // vibratory pump buzz
  tankWater.scale.y = 1 - 0.06 * ease(22.4, 44.8, t); tankWater.position.y = 0.08 + 0.12 * tankWater.scale.y;

  // --- gauge ---
  let bar = track(pressureKeys, t)[0];
  if (t > 38 && t < 44.6) bar += 0.15 * Math.sin((t - 38) * 3.1);
  needle.rotation.z = (135 - 270 * bar / 15) * Math.PI / 180;

  // --- extraction: two streams, cup fills ---
  const pour = win(t, 40.7, 44.5, 0.35), level = 0.01 + 0.03 * ease(40.9, 44.7, t);
  const spoutY = py - 0.054, surf = CUP_Y + level;
  streams.forEach((s, i) => {
    s.visible = pour > 0.02;
    const len = spoutY - surf; s.scale.set(pour, len, pour); s.position.y = surf + len / 2;
    s.position.x = PX + (i ? 0.012 : -0.012) + Math.sin(t * 7 + i) * 0.0006;
  });
  const filled = ease(40.9, 44.7, t);
  cupCoffee.visible = cupCrema.visible = filled > 0.001;
  cupCoffee.scale.y = level - 0.01; cupCoffee.position.y = 0.01 + (level - 0.01) / 2;
  cupCrema.position.y = level + 0.001; cupCrema.scale.setScalar(Math.min(1, 0.75 + level * 8));

  // --- labels ---
  for (const [s, a, b] of labels) { const o = win(t, a, b, 0.3); s.visible = o > 0.01; s.material.opacity = o; }

  // --- camera ---
  const c = track(camKeys, t);
  for (let i = 0; i < 3; i++) c[i] = c[i + 3] + (c[i] - c[i + 3]) * 1.12;
  camera.position.set(c[0], c[1], c[2]); camera.lookAt(c[3], c[4], c[5]);
  renderer.render(scene, camera);
}
for (const im of [pile, beansFalling, grounds, waterDrops]) im.frustumCulled = false;
setTime(0);

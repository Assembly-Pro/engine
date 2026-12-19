// Spinning 3D logo text. Letters are extruded 5x7 blocks (no font file needed).
import * as THREE from 'three';

export const controls = {
  text: { type: 'text', default: 'APPA', label: 'Text' },
  color: { type: 'color', default: '#A3E5B5', label: 'Color' },
  turns: { type: 'number', default: 1, min: 0, max: 10, step: 0.25, label: 'Turns per clip' },
  tilt: { type: 'number', default: 12, min: -45, max: 45, label: 'Tilt (degrees)' },
};

// 5x7 glyphs, one byte per row (low 5 bits, left = 0x10).
const FONT = {
  A: '0E11111F111111', B: '1E11111E11111E', C: '0E11101010110E', D: '1C12111111121C', E: '1F10101E10101F',
  F: '1F10101E101010', G: '0E11101711110F', H: '1111111F111111', I: '0E04040404040E', J: '0702020202120C',
  K: '11121418141211', L: '1010101010101F', M: '111B1515111111', N: '11111915131111', O: '0E11111111110E',
  P: '1E11111E101010', Q: '0E11111115120D', R: '1E11111E141211', S: '0F10100E01011E', T: '1F040404040404',
  U: '1111111111110E', V: '11111111110A04', W: '1111111515150A', X: '11110A040A1111', Y: '11110A04040404',
  Z: '1F01020408101F', 0: '0E11131519110E', 1: '040C040404040E', 2: '0E11010204081F', 3: '1F02040201110E',
  4: '02060A121F0202', 5: '1F101E0101110E', 6: '0608101E11110E', 7: '1F010204080808', 8: '0E11110E11110E',
  9: '0E11110F01020C',
};

let renderer, scene, camera, group, mesh, material, built = null;

export async function setup(ctx) {
  renderer = new THREE.WebGPURenderer({ canvas: ctx.canvas, antialias: true });
  await renderer.init();
  scene = new THREE.Scene();
  scene.add(new THREE.HemisphereLight(0xffffff, 0x334455, 1.5));
  const sun = new THREE.DirectionalLight(0xffffff, 2.5);
  sun.position.set(3, 5, 8);
  scene.add(sun);
  camera = new THREE.PerspectiveCamera(35, ctx.aspect, 0.1, 1000);
  camera.position.set(0, 0, 30);
  material = new THREE.MeshStandardMaterial({ roughness: 0.35, metalness: 0.2 });
  group = new THREE.Group();
  scene.add(group);
}

// Rebuild the letter blocks only when the text changes (a cache: the picture still depends
// only on the current controls).
function build(text, aspect) {
  if (mesh) {
    group.remove(mesh);
    mesh.geometry.dispose();
  }
  const cells = [];
  const chars = [...text.toUpperCase()];
  chars.forEach((ch, i) => {
    const hex = FONT[ch] ?? '';
    for (let row = 0; row < 7; row++) {
      const bits = parseInt(hex.slice(row * 2, row * 2 + 2), 16) || 0;
      for (let col = 0; col < 5; col++) if (bits & (0x10 >> col)) cells.push([i * 6 + col, 6 - row]);
    }
  });
  const width = Math.max(1, chars.length * 6 - 1);
  mesh = new THREE.InstancedMesh(new THREE.BoxGeometry(0.92, 0.92, 2), material, Math.max(1, cells.length));
  mesh.count = cells.length;
  const m = new THREE.Matrix4();
  cells.forEach(([x, y], k) => mesh.setMatrixAt(k, m.makeTranslation(x - (width - 1) / 2, y - 3, 0)));
  group.add(mesh);
  // Fit the text in the frame whatever its length.
  camera.position.z = Math.max(20, (width * 1.25) / (2 * Math.tan(THREE.MathUtils.degToRad(17.5)) * aspect));
  built = text;
}

export function render(frame, ctx) {
  if (ctx.controls.text !== built) build(ctx.controls.text, ctx.aspect);
  material.color.set(ctx.controls.color);
  const t = ctx.durationFrames > 1 ? frame / (ctx.durationFrames - 1) : 0;
  group.rotation.set(THREE.MathUtils.degToRad(ctx.controls.tilt), t * ctx.controls.turns * Math.PI * 2, 0);
  renderer.render(scene, camera);
}

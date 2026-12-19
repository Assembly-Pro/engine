// A 3D model file (glTF/GLB/OBJ) on a camera that orbits it: what `scene3d.import` makes from a
// model file. The camera is controls, so a camera move is keyframes on `orbit`, `elevation` and
// `distance` (`scene3d.keyframe`). The model's own first animation plays on the clip clock.
// An OBJ's material files (`mtllib`, `.mtl`) become the materials a glTF with the same values gets.
import * as THREE from 'three';
import { GLTFLoader } from 'three/addons/loaders/GLTFLoader.js';
import { OBJLoader } from 'three/addons/loaders/OBJLoader.js';

export const controls = {
  model: { type: 'file', default: 'MODEL_FILE', accept: ['glb', 'gltf', 'obj'], label: 'Model' },
  orbit: { type: 'number', default: 0, min: -3600, max: 3600, label: 'Camera orbit (degrees)' },
  elevation: { type: 'number', default: 15, min: -89, max: 89, label: 'Camera height (degrees)' },
  distance: { type: 'number', default: 1, min: 0.05, max: 20, label: 'Camera distance (1 = fits the frame)' },
  fov: { type: 'number', default: 35, min: 5, max: 120, label: 'Field of view (degrees)' },
};

let renderer, scene, camera, radius, mixer;

export async function setup(ctx) {
  renderer = new THREE.WebGPURenderer({ canvas: ctx.canvas, antialias: true });
  await renderer.init();
  scene = new THREE.Scene();

  const file = ctx.controls.model;
  let model, clips = [];
  if (/\.obj$/i.test(file)) {
    model = await new OBJLoader().loadAsync(file);
    await objMaterials(model, file);
  } else {
    const gltf = await new GLTFLoader().loadAsync(file);
    model = gltf.scene;
    clips = gltf.animations;
  }
  // Center the model so the camera orbits its middle.
  const box = new THREE.Box3().setFromObject(model);
  radius = Math.max(box.getSize(new THREE.Vector3()).length() / 2, 1e-6);
  model.position.sub(box.getCenter(new THREE.Vector3()));
  const pivot = new THREE.Group();
  pivot.add(model);
  scene.add(pivot);
  if (clips.length) {
    mixer = new THREE.AnimationMixer(model);
    mixer.clipAction(clips[0]).play();
  }

  scene.add(new THREE.HemisphereLight(0xffffff, 0x445566, 1.2));
  const key = new THREE.DirectionalLight(0xffffff, 2.5);
  key.position.set(1, 2, 1.5).multiplyScalar(radius * 2);
  scene.add(key);

  camera = new THREE.PerspectiveCamera(ctx.controls.fov, ctx.aspect, radius / 100, radius * 200);
}

// ---- OBJ materials (.mtl) ----
// Each `newmtl` becomes a MeshStandardMaterial with the values GLTFLoader would give the same
// material, so an OBJ and its glTF export render alike. Kd / Ke are sRGB (as three's MTLLoader
// reads them). No .mtl, or a name it does not define: OBJLoader's default material, as before.
// Problems (missing .mtl or texture) are one `warn:` line each; the model still loads.

// `ref` (as written in a .mtl or OBJ: maybe backslashes, maybe an absolute path from the
// exporter's machine) -> asset paths to try: as written relative to `dir`, then the bare file
// name in `dir`. Segments are URL-encoded (fetch decodes them), so spaces and `%` survive.
function candidates(dir, ref) {
  const clean = ref.replace(/\\/g, '/');
  const base = clean.slice(clean.lastIndexOf('/') + 1);
  const absolute = /^([a-z]:)?\//i.test(clean);
  const list = absolute ? [dir + base] : [dir + clean, dir + base];
  const norm = (p) => {
    const out = [];
    for (const seg of p.split('/')) {
      if (seg === '..' && out.length && out[out.length - 1] !== '..') out.pop();
      else if (seg !== '.' && seg !== '') out.push(seg);
    }
    return out.map(encodeURIComponent).join('/');
  };
  return [...new Set(list.map(norm))];
}

// The first candidate that loads, or null after one warning naming the file and why (none if `fallback` is null).
async function loadFirst(dir, ref, load, what, fallback) {
  let why = '';
  for (const path of candidates(dir, ref)) {
    try {
      return { path: decodeURIComponent(path), value: await load(path) };
    } catch (e) {
      why ||= String(e?.message ?? e);
    }
  }
  if (fallback !== null) console.warn(`OBJ ${what} ${JSON.stringify(ref)} could not be loaded (${why}); ${fallback}`);
  return null;
}

async function text(path) {
  const res = await fetch(path);
  if (!res.ok) throw new Error(res.statusText);
  return res.text();
}

const folder = (p) => p.slice(0, p.lastIndexOf('/') + 1);

// Texture statement `map_Kd -bm 0.5 -s 2 2 my file.png` -> { file: 'my file.png', bm: 0.5, s: [2, 2] }.
// Options take 1 value, except -o/-s/-t (1 to 3 numbers) and -mm (2); the rest is the file name.
function textureArgs(rest) {
  const opt = {};
  let m;
  while ((m = /^-(\w+)\s+/.exec(rest))) {
    rest = rest.slice(m[0].length);
    const n = m[1] === 'mm' ? 2 : 1;
    const vals = [];
    for (let i = 0; i < 3; i++) {
      const v = /^(\S+)\s*/.exec(rest);
      if (!v || (i >= n && !(['o', 's', 't'].includes(m[1]) && isFinite(Number(v[1]))))) break;
      vals.push(v[1]);
      rest = rest.slice(v[0].length);
    }
    opt[m[1]] = vals;
  }
  return { file: rest.trim(), opt };
}

function parseMtl(src, dir) {
  const mats = {};
  let cur = null;
  for (const raw of src.split(/\r?\n/)) {
    const line = raw.trim();
    if (!line || line.startsWith('#')) continue;
    const sp = line.search(/\s/);
    const key = (sp < 0 ? line : line.slice(0, sp)).toLowerCase();
    const rest = sp < 0 ? '' : line.slice(sp + 1).trim();
    if (key === 'newmtl') {
      cur = mats[rest] = { dir, maps: {} };
      continue;
    }
    if (!cur) continue;
    const nums = rest.split(/\s+/).map(Number);
    if (['kd', 'ks', 'ke'].includes(key)) cur[key] = nums.length >= 3 ? nums.slice(0, 3) : [nums[0], nums[0], nums[0]];
    else if (['ns', 'd', 'tr', 'pr', 'pm', 'illum'].includes(key)) cur[key] = nums[0];
    else if (['map_kd', 'map_ke', 'map_d', 'map_bump', 'bump', 'norm', 'map_kn'].includes(key)) cur.maps[key] = textureArgs(rest);
  }
  return mats;
}

// Roughness from Phong shininess (Ns 0..1000): the usual Blinn-Phong -> GGX match, sqrt(2 / (Ns + 2)).
// No specular colour (Ks black, or illum 0/1) = fully rough. `Pr` (PBR extension) wins when given.
function roughness(m) {
  if (m.pr !== undefined) return THREE.MathUtils.clamp(m.pr, 0, 1);
  const noSpec = (m.ks && m.ks.every((v) => v <= 0)) || m.illum === 0 || m.illum === 1;
  if (noSpec || m.ns === undefined) return 1;
  return THREE.MathUtils.clamp(Math.sqrt(2 / (Math.max(m.ns, 0) + 2)), 0.04, 1);
}

async function standardMaterial(name, m) {
  const params = { name, roughness: roughness(m), metalness: THREE.MathUtils.clamp(m.pm ?? 0, 0, 1) };
  if (m.kd) params.color = new THREE.Color().setRGB(...m.kd, THREE.SRGBColorSpace);
  if (m.ke) params.emissive = new THREE.Color().setRGB(...m.ke, THREE.SRGBColorSpace);
  const opacity = m.d ?? (m.tr !== undefined ? 1 - m.tr : 1);
  if (opacity < 1 || m.maps.map_d) Object.assign(params, { opacity, transparent: true, depthWrite: false });
  const loader = new THREE.TextureLoader();
  const slots = [
    ['map_kd', 'map', THREE.SRGBColorSpace],
    ['map_ke', 'emissiveMap', THREE.SRGBColorSpace],
    ['map_d', 'alphaMap', THREE.NoColorSpace],
    ['norm', 'normalMap', THREE.NoColorSpace],
    ['map_kn', 'normalMap', THREE.NoColorSpace],
    // `map_Bump` / `bump` is a height map, except that many exporters write normal maps there:
    // a file named like a normal map (normal, nrm, _n.) is used as one.
    ['map_bump', 'bumpMap', THREE.NoColorSpace],
    ['bump', 'bumpMap', THREE.NoColorSpace],
  ];
  const jobs = new Map(); // slot -> [texture statement, colour space]; the first statement for a slot wins
  for (const [key, slot, space] of slots) {
    const t = m.maps[key];
    const to = slot === 'bumpMap' && /(normal|nrm|_n\.)/i.test(t?.file) ? 'normalMap' : slot;
    if (t?.file && !jobs.has(to)) jobs.set(to, [t, space]);
  }
  await Promise.all([...jobs].map(async ([slot, [t, space]]) => {
    const got = await loadFirst(m.dir, t.file, (p) => loader.loadAsync(p), 'texture', 'using the flat colour');
    if (!got) return;
    const tex = got.value;
    tex.colorSpace = space;
    tex.wrapS = tex.wrapT = THREE.RepeatWrapping;
    if (t.opt.s) tex.repeat.set(Number(t.opt.s[0]), Number(t.opt.s[1] ?? t.opt.s[0]));
    if (t.opt.o) tex.offset.set(Number(t.opt.o[0]), Number(t.opt.o[1] ?? 0));
    params[slot] = tex;
    const bm = t.opt.bm ? Number(t.opt.bm[0]) : 1;
    // No tangents in an OBJ: like GLTFLoader without tangents, flip y for three's derivative tangents.
    if (slot === 'normalMap') params.normalScale = new THREE.Vector2(bm, -bm);
    if (slot === 'bumpMap') params.bumpScale = bm;
  }));
  // a glow map without `Ke` glows at full strength (three multiplies the map by `emissive`)
  if (params.emissiveMap && !m.ke) params.emissive = new THREE.Color(1, 1, 1);
  return new THREE.MeshStandardMaterial(params);
}

async function objMaterials(model, file) {
  const libs = model.materialLibraries ?? [];
  if (!libs.length) return;
  const dir = folder(file);
  const defs = {};
  const read = async (name, quiet) => {
    const got = await loadFirst(dir, name, text, 'material file', quiet ? null : 'its materials stay grey');
    if (got) Object.assign(defs, parseMtl(got.value, folder(got.path)));
    return got;
  };
  for (const lib of libs) {
    // `mtllib a.mtl b.mtl` names two files, `mtllib my file.mtl` one with a space: the whole name first.
    const spaced = /\s/.test(lib);
    if (!(await read(lib, spaced)) && spaced) for (const name of lib.split(/\s+/)) await read(name, false);
  }
  // One material per (name, flat shading, vertex colours), like OBJLoader's own cache.
  const made = new Map();
  const unknown = new Set();
  const swap = async (mat) => {
    const def = defs[mat.name];
    if (!def) {
      if (mat.name && Object.keys(defs).length && !unknown.has(mat.name)) {
        unknown.add(mat.name);
        console.warn(`OBJ material ${JSON.stringify(mat.name)} is not in the material files; it stays grey`);
      }
      return mat;
    }
    if (!mat.isMeshPhongMaterial) {
      // lines and points keep their kind and take the diffuse colour
      if (def.kd) mat.color.setRGB(...def.kd, THREE.SRGBColorSpace);
      return mat;
    }
    const key = `${mat.name}|${mat.flatShading}|${mat.vertexColors}`;
    if (!made.has(key)) {
      made.set(key, standardMaterial(mat.name, def).then((s) => {
        s.flatShading = mat.flatShading;
        s.vertexColors = mat.vertexColors;
        return s;
      }));
    }
    return made.get(key);
  };
  const meshes = [];
  model.traverse((o) => o.material && meshes.push(o));
  for (const o of meshes) {
    o.material = Array.isArray(o.material) ? await Promise.all(o.material.map(swap)) : await swap(o.material);
  }
}

export function render(frame, ctx) {
  if (mixer) mixer.setTime(ctx.time);
  const c = ctx.controls;
  camera.fov = c.fov;
  camera.updateProjectionMatrix();
  // Far enough that the bounding sphere fits the narrower side of the frame, times `distance`.
  const half = THREE.MathUtils.degToRad(c.fov) / 2;
  const fit = Math.min(Math.tan(half), Math.tan(half) * ctx.aspect);
  const r = (radius / Math.sin(Math.atan(fit))) * c.distance;
  const az = THREE.MathUtils.degToRad(c.orbit), el = THREE.MathUtils.degToRad(c.elevation);
  camera.position.set(r * Math.cos(el) * Math.sin(az), r * Math.sin(el), r * Math.cos(el) * Math.cos(az));
  camera.lookAt(0, 0, 0);
  renderer.render(scene, camera);
}

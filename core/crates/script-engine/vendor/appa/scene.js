// Scene introspection + per-frame property overrides for Three.js scripts.
// The host installs this after setup when the script draws through the 'webgpu' canvas.
// Schema and rules: docs/scene-introspection.md (Rust types in src/scene.rs).
import {
  BufferGeometry,
  Color,
  DoubleSide,
  FloatType,
  Float32BufferAttribute,
  GridHelper,
  LineBasicMaterial,
  LineSegments,
  Mesh,
  MeshBasicNodeMaterial,
  ObjectLoader,
  PerspectiveCamera,
  QuadMesh,
  Raycaster,
  RenderTarget,
  Renderer,
  Vector2,
  Vector3,
} from 'three';
import { Fn, color, float, max, positionView, screenUV, texture, uniform, vec2, vec4 } from 'three/tsl';

let hook = null;

// `currentFrame()` -> frame number; `overridesFor(frame)` -> [{id, property, value}] for that frame.
export function install(currentFrame, overridesFor) {
  if (hook) return hook; // the three module is shared, so patch the prototype once
  // view: editor free camera {position, target, fov} | null; overlay: {grid, selected} for one draw.
  hook = {
    scene: null,
    camera: null,
    renderer: null,
    capture: false,
    view: null,
    overlay: null,
    viewCam: new PerspectiveCamera(),
    outline: () => outline(hook, overridesFor(Math.max(0, currentFrame()))),
    pick: (x, y) => pick(hook, overridesFor(Math.max(0, currentFrame())), x, y),
    snapshot: (full) => snapshot(hook, overridesFor(Math.max(0, currentFrame())), full),
  };
  const draw = Renderer.prototype.render;
  let drawing = false; // inside a scene draw
  Renderer.prototype.render = function (scene, camera) {
    // A scene draw made while drawing (shadow maps render the scene through the light's camera)
    // is three's own: the overrides are already on the objects, and that camera is not the shot.
    if (drawing) return draw.call(this, scene, camera);
    // Only real scenes count; post-processing passes render quads with their own cameras.
    if (scene?.isScene) {
      hook.scene = scene;
      hook.camera = camera;
      hook.renderer = this;
    }
    // Non-scene draws (a RenderPipeline's output quad) still run in capture mode: drawing the quad
    // is what makes its TSL pass() nodes render the scene, i.e. call us back with it.
    if (!scene?.isScene) return draw.call(this, scene, camera);
    if (hook.capture) return;
    const undo = [];
    try {
      applyOverrides(scene, camera, overridesFor(Math.max(0, currentFrame())), undo);
      if (hook.overlay) addOverlay(scene, hook.overlay, undo);
      const cam = drawCamera(hook, camera);
      drawing = true;
      const out = draw.call(this, scene, cam);
      if (hook.overlay?.selected?.length) drawOutline(this, draw, scene, cam, hook.overlay.selected);
      return out;
    } finally {
      drawing = false;
      for (let i = undo.length - 1; i >= 0; i--) undo[i]();
    }
  };
  // The comp camera's depth of field (protocol 6): the frame drawn again through the same camera with
  // every surface's distance in front of it (scene units, along the view axis) instead of its
  // colour, into a float target (no tone mapping, colour conversion or antialiasing). 0 = nothing
  // (the background is not drawn). Rows top to bottom. Points, lines and sprites are left out.
  hook.depth = async (w, h) => {
    const { scene, camera, renderer } = hook;
    if (!scene || !camera || !renderer) throw new Error('depth of field needs the script to call renderer.render(scene, camera)');
    if (!depthKit) {
      const mat = new MeshBasicNodeMaterial({ side: DoubleSide, fog: false });
      mat.fragmentNode = vec4(positionView.z.negate(), 0, 0, 1);
      depthKit = { mat, target: new RenderTarget(w, h, { type: FloatType, depthBuffer: true }) };
    }
    const k = depthKit;
    if (k.target.width !== w || k.target.height !== h) k.target.setSize(w, h);
    const undo = [];
    const hidden = [];
    const saved = {
      override: scene.overrideMaterial,
      background: scene.background,
      fog: scene.fog,
      target: renderer.getRenderTarget(),
      autoClear: renderer.autoClear,
      clear: renderer.getClearColor(new Color()),
      alpha: renderer.getClearAlpha(),
    };
    try {
      applyOverrides(scene, camera, overridesFor(Math.max(0, currentFrame())), undo);
      const cam = drawCamera(hook, camera);
      scene.traverse((o) => {
        if (o.visible && (o.isPoints || o.isLine || o.isSprite)) hidden.push(o);
      });
      for (const o of hidden) o.visible = false;
      scene.overrideMaterial = k.mat;
      scene.background = null;
      scene.fog = null;
      renderer.setRenderTarget(k.target);
      renderer.setClearColor(0x000000, 0);
      renderer.autoClear = true;
      drawing = true;
      draw.call(renderer, scene, cam);
    } finally {
      drawing = false;
      for (const o of hidden) o.visible = true;
      scene.overrideMaterial = saved.override;
      scene.background = saved.background;
      scene.fog = saved.fog;
      renderer.setRenderTarget(saved.target);
      renderer.autoClear = saved.autoClear;
      renderer.setClearColor(saved.clear, saved.alpha);
      for (let i = undo.length - 1; i >= 0; i--) undo[i]();
    }
    const px = await renderer.readRenderTargetPixelsAsync(k.target, 0, 0, w, h);
    // WebGPU pads rows to 256 bytes (16-byte texels): keep the first channel of each pixel.
    const stride = px.length === w * h * 4 ? w * 4 : Math.ceil((w * 16) / 256) * 64;
    const out = new Float32Array(w * h);
    for (let y = 0; y < h; y++) for (let x = 0; x < w; x++) out[y * w + x] = px[y * stride + x * 4];
    return out;
  };
  return hook;
}
let depthKit = null;

// The camera a frame is drawn through: the editor's free camera when set, else the shot camera.
// The free camera takes the picture's own aspect (the editor's free view fills its whole area,
// whatever the shot's shape); before any draw, the shot's.
function drawCamera(h, shot) {
  if (!h.view) return shot;
  const c = h.viewCam;
  c.fov = h.view.fov;
  const size = h.renderer?.getDrawingBufferSize?.(new Vector2());
  c.aspect = size?.x > 0 && size?.y > 0 ? size.x / size.y : (shot?.aspect ?? c.aspect);
  c.near = shot?.near ?? 0.1;
  c.far = Math.max(shot?.far ?? 1000, 1000);
  c.position.fromArray(h.view.position);
  c.lookAt(h.view.target[0], h.view.target[1], h.view.target[2]);
  c.updateProjectionMatrix();
  c.updateMatrixWorld();
  return c;
}

// Editor overlay, for one draw only (never sticky, never in preview/export): a Blender-style floor
// grid with the red X and blue Z axis lines (the editor is Y-up throughout: the axis gizmo, the
// Location fields and G/R/S axis locks are three.js axes, so the floor's depth line is Z, blue),
// added to the scene and removed by
// `undo`; the selection outline is drawn after the scene (drawOutline).
function addOverlay(scene, overlay, undo) {
  if (!overlay.grid) return;
  const grid = new GridHelper(40, 40, 0x555555, 0x3a3a3a);
  const axes = new LineSegments(
    new BufferGeometry()
      .setAttribute('position', new Float32BufferAttribute([-20, 0, 0, 20, 0, 0, 0, 0, -20, 0, 0, 20], 3))
      .setAttribute('color', new Float32BufferAttribute([1, 0.033, 0.084, 1, 0.033, 0.084, 0.0212, 0.2789, 1, 0.0212, 0.2789, 1], 3)),
    new LineBasicMaterial({ vertexColors: true }),
  );
  // Blender axis colours #ff3352 (X) / #2890ff (Z) (vertex colours are linear).
  axes.renderOrder = 1; // drawn after the grid's own centre lines at the same depth
  const extra = [grid, axes];
  for (const o of extra) scene.add(o);
  undo.push(() => {
    for (const o of extra) {
      scene.remove(o);
      o.geometry.dispose();
      o.material.dispose();
    }
  });
}

// Selection outline (Blender's orange silhouette): the selected objects are drawn flat into a mask
// (layer 31, override material), then a full-screen pass paints mask edges over the frame. It shows
// through other objects, as in Blender.
// ponytail: one colour for the active and the other selected objects; Blender lightens the active one.
const OUTLINE_LAYER = 31;
let outlineKit = null;
function drawOutline(renderer, draw, scene, cam, ids) {
  const byId = idMap(scene, cam);
  const roots = ids.map((id) => byId.get(id)).filter((o) => o && o !== scene);
  if (!roots.length) return;
  const size = renderer.getDrawingBufferSize(new Vector2());
  if (!outlineKit) {
    const mask = new RenderTarget(size.x, size.y);
    const texel = uniform(new Vector2());
    const edge = Fn(() => {
      const at = (dx, dy) => texture(mask.texture, screenUV.add(vec2(dx, dy).mul(texel))).a;
      let around = float(0);
      for (const [dx, dy] of [[-2, 0], [2, 0], [0, -2], [0, 2], [-1.5, -1.5], [1.5, -1.5], [-1.5, 1.5], [1.5, 1.5]]) around = max(around, at(dx, dy));
      return around.mul(float(1).sub(at(0, 0)));
    });
    const paint = new MeshBasicNodeMaterial({ transparent: true, depthTest: false, depthWrite: false });
    paint.colorNode = color(0xffa040);
    paint.opacityNode = edge();
    const flat = new MeshBasicNodeMaterial({ color: 0xffffff, fog: false });
    outlineKit = { mask, texel, quad: new QuadMesh(paint), flat };
  }
  const k = outlineKit;
  if (k.mask.width !== size.x || k.mask.height !== size.y) k.mask.setSize(size.x, size.y);
  k.texel.value.set(1 / size.x, 1 / size.y);
  const marked = [];
  for (const r of roots) r.traverse((o) => marked.push(o));
  const saved = {
    layers: cam.layers.mask,
    override: scene.overrideMaterial,
    background: scene.background,
    target: renderer.getRenderTarget(),
    autoClear: renderer.autoClear,
    clear: renderer.getClearColor(new Color()),
    alpha: renderer.getClearAlpha(),
  };
  try {
    for (const o of marked) o.layers.enable(OUTLINE_LAYER);
    cam.layers.set(OUTLINE_LAYER);
    scene.overrideMaterial = k.flat;
    scene.background = null;
    renderer.setRenderTarget(k.mask);
    renderer.setClearColor(0x000000, 0);
    renderer.autoClear = true;
    draw.call(renderer, scene, cam);
    renderer.setRenderTarget(saved.target);
    renderer.autoClear = false;
    k.quad.render(renderer);
  } finally {
    for (const o of marked) o.layers.disable(OUTLINE_LAYER);
    cam.layers.mask = saved.layers;
    scene.overrideMaterial = saved.override;
    scene.background = saved.background;
    renderer.setRenderTarget(saved.target);
    renderer.autoClear = saved.autoClear;
    renderer.setClearColor(saved.clear, saved.alpha);
  }
}

// ---------------------------------------------------------------- overrides

const materialCopies = new WeakMap(); // object -> { src: Material[], copies: Material[] }

function applyOverrides(scene, camera, list, undo) {
  const swapped = new Map(); // object -> its private material copies for this draw
  // camera.target aims from the (possibly overridden) position, so it goes last.
  const ordered = [
    ...list.filter((o) => o.property !== 'camera.target'),
    ...list.filter((o) => o.property === 'camera.target'),
  ];
  const byId = ordered.length ? idMap(scene, camera) : null;
  for (const o of ordered) {
    const obj = byId.get(o.id);
    if (!obj) throw new Error(`override target not found: ${o.id} (${o.property})`);
    const [group, key] = o.property.split('.');
    if (group === 'material') {
      if (!obj.material) throw new Error(`override ${o.property}: ${describeObj(obj)} has no material`);
      let mats = swapped.get(obj);
      if (!mats) {
        mats = privateMaterials(obj, undo);
        swapped.set(obj, mats);
      }
      for (const m of mats) setMaterial(m, key, o.value, obj);
    } else {
      undo.push(setProperty(obj, o.property, o.value));
    }
  }
}

// Swap in per-object material copies (refreshed from the originals every draw) so an override
// on one object never leaks into other objects sharing the material.
function privateMaterials(obj, undo) {
  const original = obj.material;
  const src = Array.isArray(original) ? original : [original];
  let c = materialCopies.get(obj);
  if (!c || c.src.length !== src.length || c.src.some((m, i) => m !== src[i])) {
    c = { src, copies: src.map((m) => m.clone()) };
    materialCopies.set(obj, c);
  }
  c.copies.forEach((m, i) => m.copy(src[i]));
  obj.material = Array.isArray(original) ? c.copies : c.copies[0];
  undo.push(() => {
    obj.material = original;
  });
  return c.copies;
}

function setMaterial(m, key, v, obj) {
  if (!(key in m)) throw new Error(`override material.${key}: ${m.type} on ${describeObj(obj)} has no ${key}`);
  if (key === 'color' || key === 'emissive') m[key].set(v);
  else m[key] = v;
  if (key === 'opacity' && v < 1) m.transparent = true;
}

function setProperty(obj, property, v) {
  const need = (ok, what) => {
    if (!ok) throw new Error(`override ${property}: ${describeObj(obj)} is not ${what}`);
  };
  switch (property) {
    case 'position':
    case 'rotation':
    case 'scale': {
      const old = obj[property].clone();
      obj[property].set(v[0], v[1], v[2]);
      return () => obj[property].copy(old);
    }
    case 'visible': {
      const old = obj.visible;
      obj.visible = v;
      return () => {
        obj.visible = old;
      };
    }
    case 'light.color':
    case 'light.intensity': {
      need(obj.isLight, 'a light');
      const key = property.slice(6);
      const old = key === 'color' ? obj.color.clone() : obj.intensity;
      if (key === 'color') obj.color.set(v);
      else obj.intensity = v;
      return () => (key === 'color' ? obj.color.copy(old) : (obj.intensity = old));
    }
    case 'camera.fov':
    case 'camera.near':
    case 'camera.far': {
      const key = property.slice(7);
      need(obj.isCamera && key in obj, key === 'fov' ? 'a perspective camera' : 'a camera');
      const old = obj[key];
      obj[key] = v;
      obj.updateProjectionMatrix();
      return () => {
        obj[key] = old;
        obj.updateProjectionMatrix();
      };
    }
    case 'camera.target': {
      need(obj.isCamera, 'a camera');
      const old = obj.quaternion.clone();
      obj.lookAt(v[0], v[1], v[2]);
      return () => obj.quaternion.copy(old);
    }
    default:
      throw new Error(`unknown override property: ${property}`);
  }
}

function describeObj(o) {
  return `${o.type} "${o.name}" (${o.uuid})`;
}

// ---------------------------------------------------------------- ids

// Object ids are paths ("scene/Group/Mesh#1"): the name, or the type for unnamed objects, with
// "#k" for the k-th sibling sharing it; a shot camera outside the scene is "camera". Unlike
// Three.js uuids they survive objects being created in render() (seeded per frame) or in a
// different order. Renaming or reordering same-named siblings changes them.
// ponytail: rebuilt by a full traversal per draw with overrides; cache it if scenes get huge.
function idMap(scene, camera) {
  const map = new Map();
  const ids = new Map();
  // Structured scenes (vendor/appa/structured.js) address objects by their stored uuid.
  // Objects made at runtime (models, script component children) have no id of their own.
  if (scene.userData?.appaStructured) {
    scene.traverse((o) => {
      if (!isData(scene, o)) return;
      map.set(o.uuid, o);
      ids.set(o, o.uuid);
    });
    if (!ids.has(camera)) {
      map.set('camera', camera);
      ids.set(camera, 'camera');
    }
    map.ids = ids;
    return map;
  }
  const walk = (o, id) => {
    map.set(id, o);
    ids.set(o, id);
    const seen = new Map();
    for (const c of o.children) {
      const key = c.name || c.type;
      const k = seen.get(key) || 0;
      seen.set(key, k + 1);
      walk(c, `${id}/${key}${k ? '#' + k : ''}`);
    }
  };
  walk(scene, 'scene');
  if (!ids.has(camera)) {
    map.set('camera', camera);
    ids.set(camera, 'camera');
  }
  map.ids = ids;
  return map;
}

// Structured scenes: is `o` part of the stored data (vendor/appa/structured.js marks them)?
function isData(scene, o) {
  const own = scene.userData?.appaData;
  return !own || own.has(o);
}

// ---------------------------------------------------------------- outline

// Structured scenes describe the frame as drawn (tracks + overrides applied); code scenes report
// the script's own values (docs/scene3d.md), with the view of the camera as drawn.
function outline(h, list) {
  const { scene, camera } = h;
  if (!scene || !camera) throw new Error('the script did not call renderer.render(scene, camera)');
  const undo = [];
  try {
    if (scene.userData?.appaStructured) applyOverrides(scene, camera, list, undo);
    scene.updateMatrixWorld();
    camera.updateMatrixWorld();
    const ids = idMap(scene, camera).ids;
    const objects = [];
    scene.traverse((o) => {
      if (ids.has(o)) objects.push(describe(o, ids));
    });
    if (!scene.getObjectById(camera.id)) objects.push(describe(camera, ids));
    // The view is always the camera as drawn, so parts project where they are seen (labels on a
    // code scene drawn through "Use composition camera").
    if (!scene.userData?.appaStructured && list.length) {
      applyOverrides(scene, camera, list, undo);
      scene.updateMatrixWorld();
      camera.updateMatrixWorld();
    }
    const cam = drawCamera(h, camera);
    cam.updateMatrixWorld();
    // The renderer switches a camera to its own depth convention on its first draw; do it here so
    // the outline is the same before and after a frame was drawn.
    const cs = h.renderer?.coordinateSystem;
    if (cs !== undefined && cam.coordinateSystem !== cs) {
      cam.coordinateSystem = cs;
      cam.updateProjectionMatrix();
    }
    const view = { view: cam.matrixWorldInverse.toArray(), projection: cam.projectionMatrix.toArray() };
    return { shot_camera: ids.get(camera), objects, view };
  } finally {
    for (let i = undo.length - 1; i >= 0; i--) undo[i]();
  }
}

// Front-most visible object under (x, y) (fractions from the top-left), through the drawn camera.
function pick(h, list, x, y) {
  const { scene, camera } = h;
  if (!scene || !camera) throw new Error('the script did not call renderer.render(scene, camera)');
  const undo = [];
  try {
    applyOverrides(scene, camera, list, undo);
    scene.updateMatrixWorld();
    const cam = drawCamera(h, camera);
    cam.updateMatrixWorld();
    const ray = new Raycaster();
    ray.setFromCamera(new Vector2(x * 2 - 1, 1 - y * 2), cam);
    const visible = (o) => {
      for (let p = o; p; p = p.parent) if (!p.visible) return false;
      return true;
    };
    const hit = ray.intersectObject(scene, true).find((i) => visible(i.object) && !i.object.isLine && !i.object.isPoints);
    if (!hit) return null;
    const ids = idMap(scene, camera).ids;
    // A hit on runtime-made geometry (a model's meshes) selects its nearest data ancestor.
    let o = hit.object;
    while (o && !ids.has(o)) o = o.parent;
    return o ? { id: ids.get(o), point: v3(hit.point) } : null;
  } finally {
    for (let i = undo.length - 1; i >= 0; i--) undo[i]();
  }
}

// ---------------------------------------------------------------- snapshot (convert to editable)

// The frame as drawn (overrides applied), as data: `pose` lists every object's animatable values
// (keyed by uuid); with `full`, also `scene` (ObjectLoader JSON with position/rotation/scale instead
// of matrices, the shot camera added when it is outside the scene), the shot camera's uuid and
// `ids` (outline path id -> uuid).
function snapshot(h, list, full) {
  const { scene, camera } = h;
  if (!scene || !camera) throw new Error('the script did not call renderer.render(scene, camera)');
  const undo = [];
  try {
    applyOverrides(scene, camera, list, undo);
    const objects = [];
    scene.traverse((o) => objects.push(o));
    const outside = !scene.getObjectById(camera.id);
    if (outside) objects.push(camera);
    const pose = objects.map(poseOf);
    if (!full) return { pose };
    keepEditedVertices(objects, undo);
    const json = scene.toJSON();
    if (outside) (json.object.children ??= []).push(camera.toJSON().object);
    const byUuid = new Map(objects.map((o) => [o.uuid, o]));
    const local = (n) => {
      const o = byUuid.get(n.uuid);
      if (o) {
        delete n.matrix;
        n.position = v3(o.position);
        n.rotation = [o.rotation.x, o.rotation.y, o.rotation.z];
        n.scale = v3(o.scale);
      }
      for (const c of n.children ?? []) local(c);
    };
    local(json.object);
    // An environment map (RoomEnvironment, HDR) is a GPU texture toJSON drops; leave a marker so
    // the runner can rebuild one (runtime lane) and convert can say it is missing.
    if (scene.environment) (json.object.userData ??= {}).appaEnvironment = { intensity: scene.environmentIntensity ?? 1 };
    const ids = {};
    for (const [o, id] of idMap(scene, camera).ids) ids[id] = o.uuid;
    return { pose, scene: json, camera: camera.uuid, ids };
  } finally {
    for (let i = undo.length - 1; i >= 0; i--) undo[i]();
  }
}

// toJSON stores a primitive (PlaneGeometry, BoxGeometry...) as its parameters unless three saw a
// transform (`_transformed`); vertices a script wrote by hand (a curled sheet of paper) would come
// back flat. Rebuild each such primitive from its parameters and keep the vertex data when it
// differs. ponytail: rebuilds every untransformed primitive once per convert (cheap at editor sizes).
function keepEditedVertices(objects, undo) {
  const seen = new Set();
  const loader = new ObjectLoader();
  for (const o of objects) {
    const g = o.geometry;
    if (!g?.isBufferGeometry || g.parameters === undefined || g._transformed === true || seen.has(g)) continue;
    seen.add(g);
    let same = false;
    try {
      const j = new Mesh(g).toJSON();
      const rebuilt = loader.parseGeometries(j.geometries, loader.parseShapes(j.shapes))[g.uuid];
      same = sameArray(rebuilt?.attributes.position?.array, g.attributes.position?.array) && sameArray(rebuilt?.index?.array, g.index?.array);
    } catch {
      same = false; // cannot rebuild it: keep the data
    }
    if (!same) {
      g._transformed = true;
      undo.push(() => { g._transformed = false; });
    }
  }
}

function sameArray(a, b) {
  if (!a || !b) return !a && !b;
  if (a.length !== b.length) return false;
  for (let i = 0; i < a.length; i++) if (Math.abs(a[i] - b[i]) > 1e-6) return false;
  return true;
}

// Values per track property (names as in Property); the first material stands for the object.
function poseOf(o) {
  const m = Array.isArray(o.material) ? o.material[0] : o.material;
  const p = {
    uuid: o.uuid,
    position: v3(o.position),
    rotation: [o.rotation.x, o.rotation.y, o.rotation.z],
    scale: v3(o.scale),
    visible: o.visible,
  };
  if (m) {
    if (m.color) p['material.color'] = hex(m.color);
    if (m.emissive) p['material.emissive'] = hex(m.emissive);
    if (typeof m.roughness === 'number') p['material.roughness'] = m.roughness;
    if (typeof m.metalness === 'number') p['material.metalness'] = m.metalness;
    p['material.opacity'] = m.opacity;
  }
  if (o.isLight) {
    p['light.color'] = hex(o.color);
    p['light.intensity'] = o.intensity;
  }
  if (o.isPerspectiveCamera) p['camera.fov'] = o.fov;
  if (o.isCamera) {
    p['camera.near'] = o.near;
    p['camera.far'] = o.far;
  }
  return p;
}

const v3 = (v) => [v.x, v.y, v.z];
const hex = (c) => (c ? '#' + c.getHexString() : null);
const num = (x) => (typeof x === 'number' ? x : null);

function kindOf(o) {
  if (o.isScene) return 'scene';
  if (o.isCSS2DObject || o.isCSS3DObject) return 'other';
  if (o.isCamera) return 'camera';
  if (o.isLight) return 'light';
  if (o.isText || o.geometry?.type === 'TextGeometry') return 'text';
  if (o.isMesh) return 'mesh';
  if (o.isGroup || o.type === 'Object3D') return 'group';
  return 'other';
}

function describe(o, ids) {
  const mats = o.material ? (Array.isArray(o.material) ? o.material : [o.material]) : [];
  return {
    id: ids.get(o),
    name: o.name,
    kind: kindOf(o),
    three_type: o.type,
    parent: o.parent ? (ids.get(o.parent) ?? null) : null,
    children: o.children.filter((c) => ids.has(c)).map((c) => ids.get(c)),
    position: v3(o.position),
    rotation: [o.rotation.x, o.rotation.y, o.rotation.z],
    scale: v3(o.scale),
    visible: o.visible,
    materials: mats.map((m) => ({
      three_type: m.type,
      color: hex(m.color),
      roughness: num(m.roughness),
      metalness: num(m.metalness),
      opacity: m.opacity,
      emissive: hex(m.emissive),
      has_map: !!m.map,
    })),
    light: o.isLight
      ? {
          color: hex(o.color),
          intensity: o.intensity,
          ground_color: hex(o.groundColor),
          distance: num(o.distance),
          decay: num(o.decay),
          angle: num(o.angle),
          penumbra: num(o.penumbra),
          target: o.target?.isObject3D ? v3(o.target.getWorldPosition(new Vector3())) : null,
        }
      : null,
    camera: o.isCamera
      ? {
          projection: o.isPerspectiveCamera ? 'perspective' : o.isOrthographicCamera ? 'orthographic' : 'other',
          fov: num(o.fov),
          aspect: num(o.aspect),
          near: o.near,
          far: o.far,
          zoom: o.zoom,
          world_position: v3(o.getWorldPosition(new Vector3())),
          direction: v3(o.getWorldDirection(new Vector3())),
        }
      : null,
    matrix_world: o.matrixWorld.toArray(),
    label: o.isCSS2DObject || o.isCSS3DObject
      ? {
          renderer: o.isCSS2DObject ? 'css2d' : 'css3d',
          text: String(o.element?.innerText ?? o.element?.textContent ?? ''),
          class_name: String(o.element?.className ?? ''),
        }
      : null,
  };
}

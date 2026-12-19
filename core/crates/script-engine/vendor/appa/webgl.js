// WebGL-style Three.js on the WebGPU engine: `new THREE.WebGLRenderer(opts)` is a WebGPURenderer
// that starts its own init(), because WebGL code never awaits one. The host awaits `settle()`
// after setup, so the first frame finds the backend ready. See compat/COMPAT.md (WebGL section).
import { CubeRenderTarget, InstancedBufferAttribute, PMREMGenerator, PointsNodeMaterial, Sprite, TSL, WebGPURenderer } from '../three/build/three.webgpu.js';

const pending = new Set();

function track(p) {
  pending.add(p);
  const done = () => pending.delete(p);
  p.then(done, done);
  return p;
}

/** Host: wait for every WebGLRenderer init and the work queued behind it (rejects on failure). */
export async function settle() {
  while (pending.size) await Promise.all([...pending]);
}

// What WebGL code reads off `renderer.capabilities` (mostly getMaxAnisotropy for textures).
const capabilities = {
  isWebGL2: true,
  precision: 'highp',
  maxTextures: 16,
  maxTextureSize: 8192,
  maxCubemapSize: 8192,
  maxSamples: 4,
  getMaxAnisotropy: () => 16,
  getMaxPrecision: () => 'highp',
};

const ONLY_ONE = 'Only one WebGLRenderer can draw a clip: reuse the first renderer instead of making another';

// WebGPU draws `THREE.Points` one pixel wide whatever `material.size` says (it has no point size), so a WebGL page's
// particles, starfields and sprite dots shrank to specks or vanished (a textured point sampled one corner of its
// sprite). A Points object with a plain PointsMaterial (size attenuation, or a size above 1 px) is drawn as an
// instanced sprite of the same look instead (PointsNodeMaterial's sized-point path, WebGL's size attenuation, at
// least 1 px like a GL point): one quad per point, kept in step with the points every draw.
const spritePoints = new WeakMap();
const SYNCED = ['size', 'sizeAttenuation', 'opacity', 'transparent', 'blending', 'depthWrite', 'depthTest', 'alphaTest', 'map', 'alphaMap', 'fog', 'visible'];

// The points' attribute as a per-instance attribute over the same array, uploaded again when the points change it.
function perPoint(attr, old) {
  const inst = old && old.array === attr.array ? old : Object.assign(new InstancedBufferAttribute(attr.array, attr.itemSize), { seen: -1 });
  if (inst.seen !== attr.version) {
    inst.seen = attr.version;
    inst.needsUpdate = true;
  }
  return inst;
}

function sizedPoints(scene) {
  scene.traverse((p) => {
    const m = p.material;
    if (!p.isPoints || !m?.isPointsMaterial || m.isNodeMaterial || Array.isArray(m) || !(m.sizeAttenuation || m.size > 1)) return;
    const g = p.geometry, pos = g?.attributes?.position;
    if (!pos) return;
    let s = spritePoints.get(p);
    const colors = m.vertexColors ? g.attributes.color : undefined;
    const ipos = perPoint(pos, s?.userData.pos);
    const icol = colors && perPoint(colors, s?.userData.col);
    if (!s || s.userData.pos !== ipos || s.userData.col !== icol || s.userData.sizeAttenuation !== m.sizeAttenuation) {
      if (s) p.remove(s);
      const sm = new PointsNodeMaterial();
      sm.positionNode = TSL.instancedBufferAttribute(ipos);
      // at least one pixel: attenuation multiplies the size by (half the canvas height) / depth afterwards
      const px = TSL.positionView.z.negate().div(TSL.screenSize.y.mul(0.5));
      sm.sizeNode = TSL.max(TSL.materialPointSize, m.sizeAttenuation ? px : TSL.float(1));
      if (icol) sm.colorNode = TSL.materialColor.mul(TSL.vec4(TSL.instancedBufferAttribute(icol).xyz, 1));
      s = new Sprite(sm);
      s.userData = { pos: ipos, col: icol, sizeAttenuation: m.sizeAttenuation };
      s.frustumCulled = false;
      spritePoints.set(p, s);
      p.add(s);
      p.layers.disableAll(); // the 1 px points themselves no longer draw (children keep their own layers)
    }
    const sm = s.material;
    for (const k of SYNCED) if (sm[k] !== m[k]) sm[k] = m[k];
    if (!sm.color.equals(m.color)) sm.color.copy(m.color);
    const range = g.drawRange;
    s.count = Math.max(0, Math.min(pos.count - range.start, range.count));
    s.renderOrder = p.renderOrder;
  });
}

export class WebGLRenderer extends WebGPURenderer {
  // `context` is a WebGL context and never applies; preserveDrawingBuffer/powerPreference are
  // ignored (every frame is read back). WebGL's canvas is opaque unless alpha: true.
  constructor({ context: _context, alpha = false, ...parameters } = {}) {
    try {
      super({ ...parameters, alpha });
    } catch (e) {
      if (!/second <canvas>/.test(e.message)) throw e;
      throw new Error(ONLY_ONE);
    }
    // Extra canvases are real canvases now (canvas2d lane), so a second renderer no longer throws
    // above: it would draw to a canvas nobody sees. Every page lookup returns the output canvas.
    const doc = globalThis.document;
    if (doc?.querySelector && this.domElement !== doc.querySelector('canvas')) throw new Error(ONLY_ONE);
    doc?.__appaClaimCanvas?.(this.domElement);
    this.capabilities = capabilities;
    this.extensions = { get: () => null, has: () => false, init() {} };
    track(this.init());
  }

  // ponytail: the clip size is the output size, so the pixel ratio stays 1 (a hard-coded 2 would
  // otherwise fail the size check). Supersampling would need a downscale pass.
  setPixelRatio() {}

  // WebGL code often draws once at the end of a synchronous setup, before init() can finish.
  // A draw to the clip there is never shown (frame 0 draws again), so it is dropped; a draw into
  // a render target (a one-off bake) waits for the backend.
  render(scene, camera) {
    if (scene?.isObject3D) sizedPoints(scene);
    if (this.hasInitialized()) return super.render(scene, camera);
    const target = this.getRenderTarget();
    if (!target) return;
    track(
      this.init().then(() => {
        const prev = this.getRenderTarget();
        this.setRenderTarget(target);
        super.render(scene, camera);
        this.setRenderTarget(prev);
      }),
    );
  }

  readRenderTargetPixels() {
    throw new Error(
      'renderer.readRenderTargetPixels is WebGL-only (synchronous GPU reads); use ' +
        '`const pixels = await renderer.readRenderTargetPixelsAsync(target, x, y, width, height)` in an async render()',
    );
  }
}

export class WebGLCubeRenderTarget extends CubeRenderTarget {}

// `pmrem.fromScene(new RoomEnvironment())` (or fromEquirectangular / fromCubemap) right after
// `new WebGLRenderer()`: hand back the target now and fill it once the backend is ready (before
// frame 0, through settle()). `target(generator, args)` sizes the generator and returns the target.
function whenReady(name, target) {
  const run = PMREMGenerator.prototype[name];
  PMREMGenerator.prototype[name] = function (...args) {
    const r = this._renderer;
    if (!(r instanceof WebGLRenderer) || r.hasInitialized()) return run.apply(this, args);
    const renderTarget = target(this, args);
    track(r.init().then(() => run.apply(this, args)));
    return renderTarget;
  };
}
whenReady('fromScene', (g, a) => {
  g._setSize(a[4]?.size ?? 256);
  a[4] = { ...a[4], renderTarget: a[4]?.renderTarget ?? g._allocateTarget(true) };
  return a[4].renderTarget;
});
const fromTexture = (g, a) => {
  g._setSizeFromTexture(a[0]);
  return (a[1] ??= g._allocateTarget(false));
};
whenReady('fromEquirectangular', fromTexture);
whenReady('fromCubemap', fromTexture);

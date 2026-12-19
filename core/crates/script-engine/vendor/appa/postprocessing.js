// Legacy (WebGL) post-processing on the WebGPU engine. Every `three/addons/postprocessing/*.js`
// (and `three/examples/jsm/postprocessing/*.js`) import resolves to this module. EffectComposer
// keeps the familiar pass list and builds the equivalent RenderPipeline from TSL nodes (bloom,
// depth of field, FXAA/SMAA, film, afterimage, ...). Pass parameters stay live: `bloom.strength = 2`
// or `pass.uniforms.amount.value = 0.01` writes the uniform the node reads each frame.
// The pipeline always ends with tone mapping + output color space, as OutputPass does in WebGL.
// See compat/COMPAT.md (WebGL section) for what maps to what.
import {
  BufferGeometry,
  Color,
  Float32BufferAttribute,
  HalfFloatType,
  Mesh,
  NodeUpdateType,
  OrthographicCamera,
  RenderPipeline,
  RenderTarget,
  RendererUtils,
  ShaderMaterial,
  TempNode,
  Vector2,
} from 'three/webgpu';
import { cloneUniforms } from '../three/build/three.core.js';
import { Fn, Loop, convertToTexture, dot, exp, float, int, luminance, max, min, mix, pass, passTexture, uniform, uv, vec2, vec3, vec4 } from 'three/tsl';
import { bloom } from 'three/addons/tsl/display/BloomNode.js';
import OutlineNode from 'three/addons/tsl/display/OutlineNode.js';
import { dof } from 'three/addons/tsl/display/DepthOfFieldNode.js';
import { fxaa } from 'three/addons/tsl/display/FXAANode.js';
import { smaa } from 'three/addons/tsl/display/SMAANode.js';
import { afterImage } from 'three/addons/tsl/display/AfterImageNode.js';
import { film } from 'three/addons/tsl/display/FilmNode.js';
import { rgbShift } from 'three/addons/tsl/display/RGBShiftNode.js';
import { dotScreen } from 'three/addons/tsl/display/DotScreenNode.js';
import { sepia } from 'three/addons/tsl/display/Sepia.js';


// `pass.<name>` (and `pass.uniforms.<name>.value`) read and write a TSL uniform.
function params(p, values) {
  p.uniforms = {};
  for (const [k, v] of Object.entries(values)) {
    const u = (p.uniforms[k] = uniform(v));
    Object.defineProperty(p, k, { get: () => u.value, set: (x) => (u.value = x), enumerable: true });
  }
}

export class Pass {
  constructor() {
    this.isPass = true;
    this.enabled = true;
    this.needsSwap = true;
    this.clear = false;
    this.renderToScreen = false;
  }
  setSize() {}
  dispose() {}
}

export class RenderPass extends Pass {
  constructor(scene, camera) {
    super();
    this.scene = scene;
    this.camera = camera;
  }
  _node(input, ctx) {
    ctx.scenePass = this._pass = pass(this.scene, this.camera);
    const color = ctx.scenePass.getTextureNode('output');
    // A second RenderPass (clear = false in WebGL) draws over what came before.
    return input ? vec4(mix(input.rgb, color.rgb, color.a), input.a.max(color.a)) : color;
  }
}

// `glow` (rgb) added onto `input`. The blending also adds into alpha (SRC_ALPHA, ONE), so glow over a transparent
// clear (a page that shows the footage around its 3D) stays visible: the alpha rises to the glow's brightest channel.
const addGlow = (input, glow) => vec4(input.rgb.add(glow), max(input.a, min(max(max(glow.r, glow.g), glow.b), 1)));

export class UnrealBloomPass extends Pass {
  constructor(_resolution, strength = 1, radius = 0, threshold = 0) {
    super();
    params(this, { strength, radius, threshold });
  }
  _node(input) {
    const u = this.uniforms;
    // WebGL's pass adds its glow with AdditiveBlending (SRC_ALPHA, ONE) into a float target, and
    // the glow's alpha is strength x the summed mip factors (its blurs write alpha 1): the glow
    // lands multiplied by that alpha. BloomNode returns the same vec4; apply it the same way.
    const glow = bloom(input, u.strength, u.radius, u.threshold);
    return addGlow(input, glow.rgb.mul(glow.a));
  }
}

// The old BloomPass(strength, kernelSize, sigma): a full-image glow (no threshold). As in WebGL: a
// separable gaussian (ConvolutionShader, `kernelSize` taps 1/512 of the frame apart, so the same
// share of the frame at any resolution) in half float, then CombineShader (strength x blur) added
// with AdditiveBlending (SRC_ALPHA, ONE): the glow lands as strength^2 x blur x blurred alpha.
export class BloomPass extends Pass {
  constructor(strength = 1, kernelSize = 25, sigma = 4) {
    super();
    params(this, { strength });
    // three's buildKernel: 2 * ceil(3 sigma) + 1 taps (at most 25), normalized; missing taps weigh 0.
    const n = Math.min(2 * Math.ceil(sigma * 3) + 1, 25);
    const g = Array.from({ length: n }, (_, i) => Math.exp(-((i - (n - 1) / 2) ** 2) / (2 * sigma * sigma)));
    const sum = g.reduce((a, b) => a + b, 0);
    this._kernel = Array.from({ length: kernelSize }, (_, i) => (g[i] ?? 0) / sum);
  }
  _node(input) {
    const k = this._kernel;
    const blur = (tex, dir) => {
      let s = vec4(0);
      for (let i = 0; i < k.length; i++) if (k[i]) s = s.add(tex.sample(uv().add(dir.mul(i - (k.length - 1) / 2))).mul(k[i]));
      return s;
    };
    const step = 1 / 512; // BloomPass.blurX / blurY
    const glow = blur(convertToTexture(blur(convertToTexture(input), vec2(step, 0))), vec2(0, step));
    const s = this.uniforms.strength;
    return addGlow(input, glow.rgb.mul(glow.a).mul(s).mul(s));
  }
}

// WebGL OutlinePass on three's OutlineNode. Two OutlineNode differences from WebGL are undone here:
// its edge, blur and composite targets are 8-bit (WebGL: half float, so a glow over 1 is not clipped)
// and its quarter-resolution glow blur steps in half-resolution texels (WebGL: quarter-resolution
// texels, a glow twice as wide).
const OUTLINE_MAX_RADIUS = 4;
class WebGLOutlineNode extends OutlineNode {
  constructor(scene, camera, params) {
    super(scene, camera, params);
    for (const t of [
      this._renderTargetMaskDownSampleBuffer,
      this._renderTargetEdgeBuffer1,
      this._renderTargetEdgeBuffer2,
      this._renderTargetBlurBuffer1,
      this._renderTargetBlurBuffer2,
      this._renderTargetComposite,
    ]) {
      t.texture.type = HalfFloatType;
    }
    this._quarterSize = uniform(new Vector2(1, 1));
  }
  setSize(width, height) {
    super.setSize(width, height);
    this._quarterSize.value.set(this._renderTargetEdgeBuffer2.width, this._renderTargetEdgeBuffer2.height);
  }
  setup(builder) {
    const out = super.setup(builder);
    // OutlinePass._getSeparableBlurMaterial(MAX_EDGE_GLOW) with texSize = the quarter-resolution size.
    const blurTex = this._blurColorTextureUniform;
    const dir = this._blurDirection;
    const size = this._quarterSize; // a uniform: sizing by a texture would bind the pass's own target
    const gaussianPdf = (x, sigma) => float(0.39894).mul(exp(float(-0.5).mul(x).mul(x).div(sigma.mul(sigma)))).div(sigma);
    this._separableBlurMaterial2.fragmentNode = Fn(() => {
      const kernelRadius = float(OUTLINE_MAX_RADIUS);
      const sigma = kernelRadius.div(2).toVar();
      const weightSum = gaussianPdf(float(0), sigma).toVar();
      const diffuseSum = blurTex.sample(uv()).mul(weightSum).toVar();
      const delta = dir.mul(vec2(1).div(size)).mul(kernelRadius).div(OUTLINE_MAX_RADIUS).toVar();
      const offset = delta.toVar();
      Loop({ start: int(1), end: int(OUTLINE_MAX_RADIUS), type: 'int', condition: '<=' }, ({ i }) => {
        const w = gaussianPdf(kernelRadius.mul(float(i)).div(OUTLINE_MAX_RADIUS), sigma);
        diffuseSum.addAssign(blurTex.sample(uv().add(offset)).add(blurTex.sample(uv().sub(offset))).mul(w));
        weightSum.addAssign(w.mul(2));
        offset.addAssign(delta);
      });
      return diffuseSum.div(weightSum);
    })();
    this._separableBlurMaterial2.needsUpdate = true;
    return out;
  }
}

// OutlinePass(resolution, scene, camera, selectedObjects): edgeStrength, edgeGlow, edgeThickness,
// pulsePeriod, visibleEdgeColor and hiddenEdgeColor stay live. WebGL adds the overlay
// (edgeStrength x mask x edges, edge alpha = edge amount) with AdditiveBlending (SRC_ALPHA, ONE), so
// the outline lands as edgeStrength^2 x edge color x edge amount^2. The pulse scales the edge colors:
// 0.625 + 0.375 cos(performance.now() * 0.01 / pulsePeriod). usePatternTexture is not supported.
export class OutlinePass extends Pass {
  constructor(_resolution, scene, camera, selectedObjects = []) {
    super();
    this.renderScene = scene;
    this.renderCamera = camera;
    this.selectedObjects = selectedObjects;
    this.usePatternTexture = false;
    this.patternTexture = null;
    this.downSampleRatio = 2;
    this.needsSwap = false;
    params(this, { edgeStrength: 3, edgeGlow: 0, edgeThickness: 1, pulsePeriod: 0 });
    this._pulse = uniform(1);
    for (const [name, value] of [
      ['visibleEdgeColor', new Color(1, 1, 1)],
      ['hiddenEdgeColor', new Color(0.1, 0.04, 0.02)],
    ]) {
      const u = (this.uniforms[name] = uniform(value));
      Object.defineProperty(this, name, { get: () => u.value, set: (c) => u.value.copy(c), enumerable: true });
    }
  }
  _node(input) {
    const u = this.uniforms;
    this._outline = new WebGLOutlineNode(this.renderScene, this.renderCamera, {
      selectedObjects: this.selectedObjects,
      edgeThickness: u.edgeThickness,
      edgeGlow: u.edgeGlow,
      downSampleRatio: this.downSampleRatio,
    });
    const o = this._outline;
    const edges = u.visibleEdgeColor.mul(o.r).add(u.hiddenEdgeColor.mul(o.g)).mul(this._pulse);
    return vec4(input.rgb.add(edges.mul(o.a).mul(u.edgeStrength).mul(u.edgeStrength)), input.a);
  }
  _frame() {
    if (this.usePatternTexture) throw new Error('OutlinePass.usePatternTexture is not supported in the 3D engine');
    Object.assign(this._outline, { selectedObjects: this.selectedObjects, scene: this.renderScene, camera: this.renderCamera });
    const period = this.pulsePeriod;
    this._pulse.value = period > 0 ? 0.625 + Math.cos((performance.now() * 0.01) / period) * 0.375 : 1;
  }
}

// Tone mapping + color space conversion happen at the end of every pipeline already.
export class OutputPass extends Pass {
  _node(input) {
    return input;
  }
}

// WebGL BokehPass: blur = clamp((depth - focus) * aperture, +-maxblur) in screen units. Mapped onto
// DepthOfFieldNode: in focus at `focus`, fully blurred maxblur / aperture world units away.
// ponytail: maxblur -> bokehScale is approximate (x100); it matches the WebGL look at 720p roughly.
export class BokehPass extends Pass {
  constructor(_scene, _camera, { focus = 1, aperture = 0.025, maxblur = 1 } = {}) {
    super();
    params(this, { focus, aperture, maxblur });
  }
  _node(input, ctx) {
    if (!ctx.scenePass) throw new Error(`BokehPass needs a RenderPass before it (its depth comes from that scene pass)`);
    const u = this.uniforms;
    return dof(input, ctx.scenePass.getViewZNode(), u.focus, u.maxblur.div(u.aperture), u.maxblur.mul(100));
  }
}

export class FXAAPass extends Pass {
  _node(input) {
    return fxaa(input);
  }
}

export class SMAAPass extends Pass {
  _node(input) {
    return smaa(input);
  }
}

// Frame-history effect: the result depends on the frames drawn before it (scrubbing differs).
export class AfterimagePass extends Pass {
  constructor(damp = 0.96) {
    super();
    params(this, { damp });
  }
  _node(input) {
    return afterImage(input, this.uniforms.damp);
  }
}

export class FilmPass extends Pass {
  constructor(intensity = 0.5, grayscale = false) {
    super();
    params(this, { intensity, grayscale: grayscale ? 1 : 0 });
  }
  _node(input) {
    const c = film(input, this.uniforms.intensity);
    return mix(c, vec4(vec3(luminance(c.rgb)), c.a), this.uniforms.grayscale);
  }
}

export class DotScreenPass extends Pass {
  constructor(_center, angle = 1.57, scale = 1) {
    super();
    params(this, { angle, scale });
  }
  _node(input) {
    return dotScreen(input, this.uniforms.angle, this.uniforms.scale);
  }
}

// Three's own GLSL shaders that have a TSL equivalent, by `shader.name`. `u` = the pass uniforms.
const SHADERS = {
  CopyShader: (input) => input,
  GammaCorrectionShader: (input) => input, // the pipeline's output transform does sRGB
  OutputShader: (input) => input,
  FXAAShader: (input) => fxaa(input),
  RGBShiftShader: (input, u) => rgbShift(input, u.amount, u.angle),
  DotScreenShader: (input, u) => dotScreen(input, u.angle, u.scale),
  SepiaShader: (input, u) => mix(input, sepia(input), u.amount),
  LuminosityShader: (input) => vec4(vec3(luminance(input.rgb)), input.a),
  VignetteShader: (input, u) => {
    const d = uv().sub(vec2(0.5)).mul(u.offset);
    return vec4(mix(input.rgb, vec3(float(1).sub(u.darkness)), dot(d, d)), input.a);
  },
};
function supportedText() {
  return (
    'Supported: RenderPass, UnrealBloomPass, BloomPass, OutlinePass, OutputPass, BokehPass, FXAAPass, SMAAPass, AfterimagePass, ' +
    `FilmPass, DotScreenPass, ShaderPass with ${Object.keys(SHADERS).join(', ')}, and ShaderPass with your own GLSL; ` +
    'or build the effect with THREE.RenderPipeline + the three/addons/tsl/display nodes.'
  );
}

export class ShaderPass extends Pass {
  constructor(shader, textureID = 'tDiffuse') {
    super();
    this.shader = shader;
    this.textureID = textureID;
    const known = !shader?.isShaderMaterial && SHADERS[shader?.name];
    if (known) {
      // Number/vector uniforms become live TSL uniforms; textures (tDiffuse) stay plain.
      this.uniforms = {};
      for (const [k, { value }] of Object.entries(shader.uniforms ?? {})) {
        const plain = value === null || value === undefined || value.isTexture;
        this.uniforms[k] = plain ? { value } : uniform(value?.clone ? value.clone() : value);
      }
      this.material = { uniforms: this.uniforms };
      this._map = known;
      return;
    }
    // Custom GLSL, as in WebGL: a ShaderMaterial (vendor/appa/glsl.js) drawn on a full-screen
    // triangle, with the previous pass bound to `textureID`.
    this.material = shader?.isShaderMaterial
      ? shader
      : new ShaderMaterial({
          name: shader?.name ?? 'unspecified',
          defines: { ...shader?.defines },
          uniforms: cloneUniforms(shader?.uniforms ?? {}),
          vertexShader: shader?.vertexShader,
          fragmentShader: shader?.fragmentShader,
        });
    this.uniforms = this.material.uniforms;
    this._map = (input) => new GlslPassNode(input, this.material, textureID);
  }
  _node(input) {
    return this._map(input, this.uniforms);
  }
}

// A GLSL ShaderPass inside the RenderPipeline: its input goes to a texture, the material draws a
// full-screen triangle into the node's own target once per frame (like AfterImageNode).
let rendererState;
const drawSize = new Vector2();
class GlslPassNode extends TempNode {
  constructor(input, material, textureID) {
    super('vec4');
    this.input = convertToTexture(input);
    this.quad = new FullScreenQuad(material);
    this.textureID = textureID;
    this.target = new RenderTarget(1, 1, { type: HalfFloatType });
    this.target.texture.name = 'ShaderPass';
    // `_` keeps it out of getChildren(): the texture points back at this node, so traverse() would loop.
    this._output = passTexture(this, this.target.texture);
    this.updateBeforeType = NodeUpdateType.FRAME;
  }
  setSize(width, height) {
    this.target.setSize(width, height);
  }
  updateBefore({ renderer }) {
    renderer.getDrawingBufferSize(drawSize);
    this.setSize(drawSize.x, drawSize.y);
    const u = this.quad.material.uniforms;
    (u[this.textureID] ??= { value: null }).value = this.input.value;
    rendererState = RendererUtils.resetRendererState(renderer, rendererState);
    renderer.setRenderTarget(this.target);
    this.quad.render(renderer);
    RendererUtils.restoreRendererState(renderer, rendererState);
  }
  setup(builder) {
    // As three's AfterImageNode: the input joins the graph, so its pass renders before this one.
    builder.getNodeProperties(this).textureNode = this.input;
    return this._output;
  }
  dispose() {
    this.target.dispose();
  }
}

export class EffectComposer {
  constructor(renderer) {
    this.renderer = renderer;
    this.passes = [];
    this.renderToScreen = true;
    this.pipeline = new RenderPipeline(renderer);
    this._built = [];
  }
  addPass(p) {
    this.passes.push(p);
    this._build();
  }
  insertPass(p, index) {
    this.passes.splice(index, 0, p);
    this._build();
  }
  removePass(p) {
    const i = this.passes.indexOf(p);
    if (i !== -1) this.passes.splice(i, 1);
    this._build();
  }
  isLastEnabledPass(index) {
    return this.passes.slice(index + 1).every((p) => !p.enabled);
  }
  // Built when passes change (not at the first frame) so SMAA's lookup textures load during setup.
  _build() {
    const on = this.passes.filter((p) => p.enabled);
    if (on.length === this._built.length && on.every((p, i) => p === this._built[i])) return;
    let node = null;
    const ctx = {};
    for (const p of on) {
      const name = p.constructor?.name ?? 'Pass';
      if (typeof p._node !== 'function') {
        throw new Error(`${name} draws with WebGL (render(renderer, writeBuffer, readBuffer)) and cannot run in the 3D engine. ${supportedText()}`);
      }
      if (!node && !(p instanceof RenderPass)) return; // waiting for the RenderPass (insertPass(render, 0))
      node = p._node(node, ctx);
    }
    this._built = on;
    if (node) {
      this.pipeline.outputNode = node;
      this.pipeline.needsUpdate = true;
    }
  }
  render() {
    this._build();
    if (this._built.length === 0) throw new Error('EffectComposer has no passes: add a RenderPass(scene, camera) first');
    // `renderPass.camera = otherCam` (a cut) or a new scene takes effect without a rebuild.
    for (const p of this._built) if (p._pass) Object.assign(p._pass, { scene: p.scene, camera: p.camera });
    for (const p of this._built) p._frame?.();
    this.pipeline.render();
  }
  // WebGL composers expose their ping-pong targets (selective bloom mixes two composers with them).
  get readBuffer() {
    throw new Error(`EffectComposer's render targets (readBuffer, writeBuffer, renderTarget1/2) do not exist in the 3D engine. ${supportedText()}`);
  }
  get writeBuffer() {
    return this.readBuffer;
  }
  get renderTarget1() {
    return this.readBuffer;
  }
  get renderTarget2() {
    return this.readBuffer;
  }
  setSize() {}
  setPixelRatio() {}
  reset() {}
  dispose() {
    this.pipeline.dispose();
  }
}

// The remaining r186 pass names: clear errors instead of "does not provide an export named".
function unsupported(name) {
  return class {
    constructor() {
      throw new Error(`${name} is not available in the 3D engine's EffectComposer yet. ${supportedText()}`);
    }
  };
}
export const ClearPass = unsupported('ClearPass');
export const ClearMaskPass = unsupported('ClearMaskPass');
export const CubeTexturePass = unsupported('CubeTexturePass');
export const GlitchPass = unsupported('GlitchPass');
export const GTAOPass = unsupported('GTAOPass');
export const HalftonePass = unsupported('HalftonePass');
export const LUTPass = unsupported('LUTPass');
export const MaskPass = unsupported('MaskPass');
export const RenderPixelatedPass = unsupported('RenderPixelatedPass');
export const RenderTransitionPass = unsupported('RenderTransitionPass');
export const SAOPass = unsupported('SAOPass');
export const SavePass = unsupported('SavePass');
export const SSAARenderPass = unsupported('SSAARenderPass');
export const SSAOPass = unsupported('SSAOPass');
export const SSRPass = unsupported('SSRPass');
export const TAARenderPass = unsupported('TAARenderPass');
export const TexturePass = unsupported('TexturePass');

// three's own Pass.js helper (custom passes draw a ShaderMaterial with it): one triangle that
// covers the view.
const quadCamera = new OrthographicCamera(-1, 1, 1, -1, 0, 1);
const quadGeometry = new BufferGeometry();
quadGeometry.setAttribute('position', new Float32BufferAttribute([-1, 3, 0, -1, -1, 0, 3, -1, 0], 3));
quadGeometry.setAttribute('uv', new Float32BufferAttribute([0, 2, 0, 0, 2, 0], 2));
export class FullScreenQuad {
  constructor(material) {
    this._mesh = new Mesh(quadGeometry, material);
  }
  dispose() {}
  render(renderer) {
    renderer.render(this._mesh, quadCamera);
  }
  get material() {
    return this._mesh.material;
  }
  set material(value) {
    this._mesh.material = value;
  }
}

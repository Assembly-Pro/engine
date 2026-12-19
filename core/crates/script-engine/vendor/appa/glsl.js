// GLSL ShaderMaterial / RawShaderMaterial under WebGPURenderer (glsl-shaders lane).
//
// `import { ShaderMaterial } from 'three'` resolves here (three-compat.js). The material is a
// NodeMaterial: at setup it rewrites the user's GLSL into a GLSL 450 program (inputs become
// private globals set by generated `appa_out_*` wrappers, one per output), has the host translate
// that to WGSL with naga (op_appa_glsl_to_wgsl, src/glsl.rs), and wires the wrappers in with
// `wgslFn`: the vertex wrapper is `vertexNode`, each varying is a TSL `varying()` of its own vertex
// wrapper, and the fragment wrapper is `fragmentNode`. Uniform values are read from
// `material.uniforms[name].value` before every draw, like WebGL.
//
// Full-screen passes: three's addons `FullScreenQuad` (postprocessing/Pass.js) + this
// ShaderMaterial is the ShaderPass path; render targets bound to sampler2D uniforms are sampled
// with GL's bottom-up v, so `texture2D(tDiffuse, vUv)` reads the right pixel. See CLIP-CONTRACT.md.
import { InstancedInterleavedBuffer, Matrix3, Matrix4, NodeMaterial, RepeatWrapping, SRGBColorSpace, Texture, Vector2, Vector3, Vector4 } from '../three/build/three.webgpu.js';
import {
  attribute,
  cameraPosition,
  cameraProjectionMatrix,
  cameraViewMatrix,
  float,
  frontFacing,
  highpModelNormalViewMatrix,
  instanceIndex,
  instancedBufferAttribute,
  mat4,
  modelViewMatrix,
  modelWorldMatrix,
  screenCoordinate,
  screenSize,
  sRGBTransferEOTF,
  texture,
  uniform,
  varying,
  vec2,
  vec3,
  vec4,
  vertexIndex,
  wgsl,
  wgslFn,
} from '../three/build/three.tsl.js';
import { cloneUniforms } from '../three/build/three.core.js';

let translate = null;
/** Host hook: `(stage, glsl) => { wgsl, line, error }` (src/glsl.rs). */
export function install(fn) {
  translate = fn;
}

// three.js catches errors thrown while it builds a material and only logs them (the mesh then
// draws black), so the first shader error is kept here and the host fails the frame with it.
let failure = null;
export function takeError() {
  const e = failure;
  failure = null;
  return e;
}

const VERTEX = 'void main() { gl_Position = projectionMatrix * modelViewMatrix * vec4(position, 1.0); }';
const FRAGMENT = 'void main() { gl_FragColor = vec4(1.0, 0.0, 0.0, 1.0); }';

// What WebGL's ShaderMaterial prefix declares (declared here only when the shader uses them).
const IMPLICIT = {
  vertex: {
    uniform: { modelMatrix: 'mat4', modelViewMatrix: 'mat4', projectionMatrix: 'mat4', viewMatrix: 'mat4', normalMatrix: 'mat3', cameraPosition: 'vec3', isOrthographic: 'bool' },
    attribute: { position: 'vec3', normal: 'vec3', uv: 'vec2', instanceMatrix: 'mat4', instanceColor: 'vec3' },
  },
  fragment: { uniform: { viewMatrix: 'mat4', cameraPosition: 'vec3', isOrthographic: 'bool' }, attribute: {} },
};
// gl_* built-ins -> [type, input?]; inputs are passed into the wrappers, the rest are outputs/sinks.
const BUILTINS = {
  vertex: { gl_Position: ['vec4'], gl_PointSize: ['float'], gl_VertexID: ['int', true], gl_InstanceID: ['int', true] },
  fragment: { gl_FragColor: ['vec4'], gl_FragCoord: ['vec4', true], gl_FrontFacing: ['bool', true], gl_PointCoord: ['vec2', true] },
};

// The `#include <chunk>`s hand-written GLSL commonly uses. Output chunks are no-ops: the renderer
// applies tone mapping and the output color space (see `linear` below).
const CHUNKS = {
  common: `#define PI 3.141592653589793
#define PI2 6.283185307179586
#define PI_HALF 1.5707963267948966
#define RECIPROCAL_PI 0.3183098861837907
#define RECIPROCAL_PI2 0.15915494309189535
#define EPSILON 1e-6
#define saturate( a ) clamp( a, 0.0, 1.0 )
#define whiteComplement( a ) ( 1.0 - saturate( a ) )
float pow2( float x ) { return x * x; }
vec3 pow2( vec3 x ) { return x * x; }
float pow3( float x ) { return x * x * x; }
float pow4( float x ) { float x2 = x * x; return x2 * x2; }
float max3( vec3 v ) { return max( max( v.x, v.y ), v.z ); }
float average( vec3 v ) { return dot( v, vec3( 0.3333333 ) ); }
float luminance( vec3 rgb ) { return dot( vec3( 0.2126729, 0.7151522, 0.0721750 ), rgb ); }
vec3 transformDirection( vec3 dir, mat4 matrix ) { return normalize( ( matrix * vec4( dir, 0.0 ) ).xyz ); }
vec3 inverseTransformDirection( vec3 dir, mat4 matrix ) { return normalize( ( vec4( dir, 0.0 ) * matrix ).xyz ); }
float rand( vec2 uv ) { float a = 12.9898, b = 78.233, c = 43758.5453; float dt = dot( uv.xy, vec2( a, b ) ), sn = mod( dt, PI ); return fract( sin( sn ) * c ); }`,
  begin_vertex: 'vec3 transformed = vec3( position );',
  beginnormal_vertex: 'vec3 objectNormal = vec3( normal );',
  project_vertex: 'vec4 mvPosition = modelViewMatrix * vec4( transformed, 1.0 ); gl_Position = projectionMatrix * mvPosition;',
  worldpos_vertex: 'vec4 worldPosition = modelMatrix * vec4( transformed, 1.0 );',
  colorspace_fragment: '',
  encodings_fragment: '',
  tonemapping_fragment: '',
  premultiplied_alpha_fragment: '',
  dithering_fragment: '',
  fog_pars_vertex: '',
  fog_vertex: '',
  fog_pars_fragment: '',
  fog_fragment: '',
};

// Functions WebGL's ShaderMaterial prefix provides without an #include (added when used).
const PRELUDE = {
  luminance: 'float luminance( vec3 rgb ) { return dot( vec3( 0.2126729, 0.7151522, 0.0721750 ), rgb ); }',
  // The renderer encodes the output itself, so these are identities (and mark the output linear).
  linearToOutputTexel: 'vec4 linearToOutputTexel( vec4 v ) { return v; }',
  sRGBTransferOETF: 'vec4 sRGBTransferOETF( vec4 v ) { return vec4( mix( pow( v.rgb, vec3( 0.41666 ) ) * 1.055 - vec3( 0.055 ), v.rgb * 12.92, vec3( lessThanEqual( v.rgb, vec3( 0.0031308 ) ) ) ), v.a ); }',
};

class GlslError extends Error {}

/** Expand `#include <chunk>`; returns the lines and, per line, the user's 1-based line. */
function expand(stage, source) {
  const lines = [];
  const map = [];
  source.split('\n').forEach((line, i) => {
    const m = line.match(/^\s*#include\s+<(\w+)>/);
    if (!m) {
      lines.push(line);
      map.push(i + 1);
      return;
    }
    const chunk = CHUNKS[m[1]];
    if (chunk === undefined) {
      throw new GlslError(`GLSL ${stage} shader line ${i + 1}: #include <${m[1]}> is not supported (supported: ${Object.keys(CHUNKS).join(', ')})\n  ${i + 1} | ${line.trim()}`);
    }
    for (const l of chunk.split('\n')) {
      lines.push(l);
      map.push(i + 1);
    }
  });
  return { code: lines.join('\n'), map };
}

const DECL = /(?<=^|[;}\n])(\s*)(?:layout\s*\([^)]*\)\s*)?(?:(?:flat|smooth|noperspective|centroid|invariant)\s+)*(uniform|varying|attribute|in|out)\s+([A-Za-z_]\w*)\s+([A-Za-z_][\w\s,[\]]*?)\s*;/g;
const nl = (s) => s.split('\n').length - 1;
const MAX_NESTING = 256;

/**
 * Rewrite one stage into GLSL 450 with wrappers. `outputs(decls)` names what to return:
 * [{ type, expr }], one `appa_out_*` wrapper each.
 */
function program(stage, source, m, outputs, texInfo) {
  const raw = m.isRawShaderMaterial === true;
  const { code: expanded, map } = expand(stage, source);
  const lineOf = (offset) => map[nl(expanded.slice(0, offset))] ?? 0;
  const fail = (line, msg) => {
    const text = source.split('\n')[line - 1]?.trim() ?? '';
    return new GlslError(`GLSL ${stage} shader line ${line}: ${msg}${text ? `\n  ${line} | ${text}` : ''}`);
  };
  const block = expanded.match(/\buniform\s+\w+\s*\{/);
  if (block) throw fail(lineOf(block.index), 'uniform blocks are not supported; declare plain uniforms');
  // naga's parser recurses per nesting level and overflows the helper's stack in the thousands.
  let depth = 0;
  for (let i = 0; i < expanded.length; i++) {
    const ch = expanded[i];
    if (ch === '(' || ch === '[' || ch === '{') depth++;
    else if (ch === ')' || ch === ']' || ch === '}') depth--;
    if (depth > MAX_NESTING) throw fail(lineOf(i), `expressions nest deeper than ${MAX_NESTING} levels`);
  }
  const d = { uniform: [], sampler: [], varying: [], attribute: [], out: [] };
  let code = expanded
    .replace(/^[ \t]*#(version|extension)\b.*$/gm, '')
    .replace(/\bprecision\s+\w+\s+\w+\s*;/g, '')
    .replace(/\b(highp|mediump|lowp)\b/g, '')
    .replace(/\bconst\s+in\b/g, 'in'); // naga's GLSL frontend has no `const in` parameters
  code = code.replace(DECL, (all, ws, q, type, names, offset) => {
    const kind = q === 'in' ? (stage === 'vertex' ? 'attribute' : 'varying') : q === 'out' ? (stage === 'vertex' ? 'varying' : 'out') : q;
    if (kind === 'uniform' && !/^(sampler\w*|float|u?int|bool|[iub]?vec[234]|mat[34])$/.test(type)) {
      // three.js only logs these and the mesh draws black.
      throw fail(lineOf(offset + ws.length), `${type} uniforms are not supported yet (use float, int, bool, vec2-4, mat3, mat4, sampler2D or arrays of them)`);
    }
    for (const name of names.split(',').map((n) => n.trim())) {
      const arr = name.match(/^([A-Za-z_]\w*)\s*\[\s*(\w+)\s*\]$/);
      if (arr && kind === 'uniform' && !/^sampler/.test(type)) {
        // Uniform arrays are passed element by element (size: a number or a material define).
        const size = Number(/^\d+$/.test(arr[2]) ? arr[2] : m.defines?.[arr[2]]);
        if (!(size > 0 && size <= 256)) throw fail(lineOf(offset + ws.length), `uniform array size ${arr[2]} must be a number or a define (1..256)`);
        for (let i = 0; i < size; i++) d.uniform.push({ name: `${arr[1]}[${i}]`, type, base: arr[1], element: i });
        continue;
      }
      if (!/^[A-Za-z_]\w*$/.test(name)) throw fail(lineOf(offset + ws.length), `${q} arrays are not supported yet (${name})`);
      if (/^sampler/.test(type)) {
        if (type !== 'sampler2D') throw fail(lineOf(offset + ws.length), `${type} uniforms are not supported yet (only sampler2D)`);
        d.sampler.push({ name });
      } else d[kind].push({ name, type });
    }
    const keep = /^sampler/.test(type) ? '' : `${type} ${names};`;
    return ws + keep + '\n'.repeat(nl(all) - nl(ws));
  });
  if (!/\bvoid\s+main\s*\(\s*(void\s*)?\)/.test(code)) throw new GlslError(`GLSL ${stage} shader: no \`void main()\` found`);
  code = code.replace(/\bvoid\s+main\s*\(\s*(void\s*)?\)/, 'void appa_main()');

  const declared = new Set(Object.values(d).flat().map((v) => v.base ?? v.name));
  const prefix = ['#version 450'];
  for (const [k, v] of Object.entries(m.defines ?? {})) prefix.push(`#define ${k} ${v === true ? '' : v}`);
  if (!raw) {
    // vertexColors: WebGL's prefix defines USE_COLOR and declares `attribute vec3 color`.
    const implicit = { ...IMPLICIT[stage], attribute: { ...IMPLICIT[stage].attribute, ...(m.vertexColors && stage === 'vertex' ? { color: 'vec3' } : {}) } };
    if (m.vertexColors) prefix.push('#define USE_COLOR');
    for (const kind of ['uniform', 'attribute']) {
      for (const [name, type] of Object.entries(implicit[kind])) {
        if (!declared.has(name) && new RegExp(`\\b${name}\\b`).test(code)) {
          d[kind].push({ name, type });
          prefix.push(`${type} ${name};`);
        }
      }
    }
  }
  if (!raw) {
    for (const [fn, src] of Object.entries(PRELUDE)) {
      if (new RegExp(`\\b${fn}\\s*\\(`).test(code) && !new RegExp(`\\w\\s+${fn}\\s*\\(`).test(code)) prefix.push(src);
    }
  }
  const builtins = [];
  for (const [name, [type, input]] of Object.entries(BUILTINS[stage])) {
    const re = new RegExp(`\\b${name}\\b`, 'g');
    if (!re.test(code) && !(name === 'gl_FragColor' && d.out.length === 0) && name !== 'gl_Position') continue;
    code = code.replace(re, `appa_${name}`);
    prefix.push(`${type} appa_${name};`);
    if (input) builtins.push({ name: `appa_${name}`, type, builtin: name });
  }
  // GLSL ES 1 sampling names (sampler2D uniforms are rewritten below; this covers the rest).
  code = code.replace(/\b(texture2D|textureCube)\s*\(/g, 'texture(').replace(/\b(texture2DLodEXT|texture2DLod|textureCubeLodEXT)\s*\(/g, 'textureLod(');
  const flips = [];
  d.sampler.forEach((smp, i) => {
    const { name } = smp;
    // three binds unfilterable textures (nearest-filtered, unfilterable float/int) without a
    // sampler, so those are read with texelFetch (nearest) instead of texture().
    Object.assign(smp, texInfo(name));
    const t = smp.nearest ? name : `sampler2D(${name}, ${name}_appa_s)`;
    const uvf = `appa_uv_${name}(p)`;
    const pos = smp.repeat ? `fract(${uvf})` : uvf;
    const read = (lod) =>
      smp.nearest
        ? `texelFetch(${name}, clamp(ivec2(floor(${pos} * vec2(textureSize(${name}, 0)))), ivec2(0), textureSize(${name}, 0) - 1), 0)`
        : stage === 'vertex' || lod
          ? `textureLod(${t}, ${uvf}, ${lod ?? '0.0'})`
          : `texture(${t}, ${uvf})`;
    prefix.push(`layout(set = 0, binding = ${2 * i}) uniform texture2D ${name};`);
    if (!smp.nearest) prefix.push(`layout(set = 0, binding = ${2 * i + 1}) uniform sampler ${name}_appa_s;`);
    prefix.push(
      `float ${name}_appa_flip;`,
      `vec2 appa_uv_${name}(vec2 p) { return vec2(p.x, mix(p.y, 1.0 - p.y, ${name}_appa_flip)); }`,
      `vec4 appa_sample_${name}(vec2 p) { return ${read()}; }`,
      `vec4 appa_sample_${name}(vec2 p, float b) { return ${smp.nearest || stage === 'vertex' ? read() : `texture(${t}, ${uvf}, b)`}; }`,
      `vec4 appa_sampleLod_${name}(vec2 p, float l) { return ${read('l')}; }`,
    );
    code = code
      .replace(new RegExp(`\\b(?:texture2D|texture)\\s*\\(\\s*${name}\\s*,`, 'g'), `appa_sample_${name}(`)
      .replace(new RegExp(`\\b(?:texture2DLodEXT|texture2DLod|textureLod)\\s*\\(\\s*${name}\\s*,`, 'g'), `appa_sampleLod_${name}(`)
      .replace(new RegExp(`(?<![.\\w])${name}\\b`, 'g'), t);
    flips.push({ name: `${name}_appa_flip`, type: 'float', flip: name });
  });

  const inputs = [...d.uniform.map((u) => ({ ...u, uniform: true })), ...(stage === 'vertex' ? d.attribute.map((a) => ({ ...a, attr: true })) : d.varying.map((v) => ({ ...v, varying: true }))), ...builtins, ...flips];
  const args = inputs.map((v, i) => `${v.type === 'bool' ? 'int' : v.type} a${i}x`).join(', ');
  const sets = inputs.map((v, i) => `${v.name} = ${v.type === 'bool' ? `a${i}x != 0` : `a${i}x`};`).join(' ');
  const outs = outputs(d);
  const wrappers = outs.map((o, i) => `${o.type} appa_out_${i}x(${args}) { ${sets} appa_main(); return ${o.expr}; }`);
  const head = prefix.join('\n');
  const glsl = `${head}\n${code}\n${wrappers.join('\n')}\nvoid main() {}\n`;

  const r = translate(stage, glsl);
  if (r.error) {
    const userLine = r.line - nl(head) - 2;
    // naga says "Unknown function" for a known function called with the wrong arguments too.
    const error = /^Unknown function/.test(r.error) ? `${r.error} (or no overload takes these argument types/count)` : r.error;
    if (r.line > 0 && userLine >= 0 && userLine < map.length) throw fail(map[userLine], error);
    throw new GlslError(`GLSL ${stage} shader: ${error}${r.line ? `\n  (generated line ${r.line}: ${glsl.split('\n')[r.line - 1]?.trim()})` : ''}`);
  }
  const at = [...r.wgsl.matchAll(/^fn appa_appa_out_\w+\(/gm)].map((x) => x.index);
  const lib = wgsl(r.wgsl.slice(0, at[0]));
  const fns = at.map((start) => {
    const end = r.wgsl.indexOf('\nfn ', start + 1);
    return wgslFn(r.wgsl.slice(start, end < 0 ? undefined : end), [lib]);
  });
  return { d, inputs, outs, fns, samplers: d.sampler, linear: /#include\s+<(colorspace|encodings)_fragment>|\blinearToOutputTexel\s*\(/.test(source) };
}

const ZERO = { float: () => 0, int: () => 0, bool: () => 0, vec2: () => new Vector2(), vec3: () => new Vector3(), vec4: () => new Vector4(), mat3: () => new Matrix3(), mat4: () => new Matrix4() };
const ONE_TYPE = { float: float, int: (v) => float(v), vec2: vec2, vec3: vec3, vec4: vec4 };

// three.js shares one built program (and its nodes) between materials with the same shaders, so
// every per-draw read goes through the material being drawn (frame.material), not the builder's.
const uniformsOf = (m, frame) => (frame?.material?.isShaderMaterial ? frame.material : m).uniforms;

/** A uniform node that follows `material.uniforms[name].value` before every draw. */
function userUniform(m, name, type, element) {
  const get = element === undefined ? (f) => uniformsOf(m, f)[name]?.value : (f) => uniformsOf(m, f)[name]?.value?.[element];
  const v = get();
  const tsl = type === 'bool' ? 'int' : type === 'vec3' && v?.isColor ? 'color' : type;
  const conv = type === 'bool' ? (x) => (x ? 1 : 0) : (x) => x;
  const init = v ?? ZERO[type]?.();
  if (init === undefined) throw new GlslError(`GLSL uniform ${name}: type ${type} is not supported yet`);
  return uniform(conv(typeof init === 'object' && init.clone ? init.clone() : init), tsl).onObjectUpdate((f) => {
    const x = get(f);
    return x === undefined || x === null ? undefined : conv(x);
  });
}

function instanceMatrixNode(builder) {
  const im = builder.object?.instanceMatrix;
  if (!im) return mat4(vec4(1, 0, 0, 0), vec4(0, 1, 0, 0), vec4(0, 0, 1, 0), vec4(0, 0, 0, 1));
  // ponytail: uploaded once; instanceMatrix changes after the first draw are not picked up.
  const buf = new InstancedInterleavedBuffer(im.array, 16, 1);
  return mat4(...[0, 4, 8, 12].map((o) => instancedBufferAttribute(buf, 'vec4', 16, o)));
}

const BUILTIN_UNIFORMS = {
  modelMatrix: () => modelWorldMatrix,
  modelViewMatrix: () => modelViewMatrix,
  projectionMatrix: () => cameraProjectionMatrix,
  viewMatrix: () => cameraViewMatrix,
  normalMatrix: () => highpModelNormalViewMatrix,
  cameraPosition: () => cameraPosition,
  isOrthographic: () => uniform(0, 'int').onRenderUpdate(({ camera }) => (camera?.isOrthographicCamera ? 1 : 0)),
};

let warnedPointCoord = false;
const EMPTY = new Texture();

function inputNode(m, v, builder, cache, varyings) {
  if (v.uniform) {
    if (v.base !== undefined) return (cache[v.name] ??= userUniform(m, v.base, v.type, v.element));
    if (m.uniforms[v.name] !== undefined) return (cache[v.name] ??= userUniform(m, v.name, v.type));
    if (BUILTIN_UNIFORMS[v.name]) return BUILTIN_UNIFORMS[v.name]();
    return ONE_TYPE[v.type]?.(0) ?? uniform(ZERO[v.type]?.() ?? 0, v.type === 'bool' ? 'int' : v.type);
  }
  if (v.attr) {
    if (v.name === 'instanceMatrix') return instanceMatrixNode(builder);
    if (v.name === 'instanceColor') return builder.object?.instanceColor ? instancedBufferAttribute(builder.object.instanceColor, 'vec3') : vec3(1);
    return attribute(v.name, v.type);
  }
  if (v.varying) return varyings[v.name] ?? ONE_TYPE[v.type]?.(0) ?? float(0);
  if (v.flip) {
    const name = v.flip;
    return uniform(0).onObjectUpdate((f) => (uniformsOf(m, f)[name]?.value?.isRenderTargetTexture ? 1 : 0));
  }
  switch (v.builtin) {
    case 'gl_FragCoord':
      return vec4(screenCoordinate.x, screenSize.y.sub(screenCoordinate.y), 0, 1);
    case 'gl_FrontFacing':
      return frontFacing;
    case 'gl_PointCoord':
      if (!warnedPointCoord) console.warn('gl_PointCoord is always vec2(0.5): WebGPU points are 1 pixel');
      warnedPointCoord = true;
      return vec2(0.5);
    case 'gl_VertexID':
      return vertexIndex;
    case 'gl_InstanceID':
      return instanceIndex;
  }
  return float(0);
}

function nearest(m, name, builder) {
  const v = m.uniforms[name]?.value;
  return v?.isTexture === true && builder.isUnfilterable(v);
}

function textureNodes(m, samplers, cache, builder) {
  return samplers.flatMap(({ name }) => {
    const key = `${name}\0tex`;
    // A null value unbinds the texture (like WebGL) instead of keeping the last one bound.
    const t = (cache[key] ??= texture(m.uniforms[name]?.value ?? EMPTY).onObjectUpdate((f) => uniformsOf(m, f)[name]?.value ?? EMPTY));
    return nearest(m, name, builder) ? [t] : [t, t];
  });
}

function build(m, builder) {
  if (!translate) throw new GlslError('GLSL shaders need the APPA scene engine host (appa/glsl install)');
  const cache = (m._appaUniformNodes ??= {});
  const texInfo = (name) => ({ nearest: nearest(m, name, builder), repeat: m.uniforms[name]?.value?.wrapS === RepeatWrapping });
  const fs = program('fragment', m.fragmentShader, m, (d) => [{ type: 'vec4', expr: d.out[0]?.name ?? 'appa_gl_FragColor' }], texInfo);
  const vs = program('vertex', m.vertexShader, m, (d) => {
    const written = new Set(d.varying.map((v) => v.name));
    return [{ type: 'vec4', expr: 'appa_gl_Position' }, ...fs.d.varying.filter((v) => written.has(v.name)).map((v) => ({ type: v.type, expr: v.name, varying: v.name }))];
  }, texInfo);
  const vargs = [...vs.inputs.map((v) => inputNode(m, v, builder, cache, {})), ...textureNodes(m, vs.samplers, cache, builder)];
  const varyings = {};
  vs.outs.forEach((o, i) => {
    if (o.varying) varyings[o.varying] = varying(vs.fns[i](vargs), o.varying);
  });
  const fargs = [...fs.inputs.map((v) => inputNode(m, v, builder, cache, varyings)), ...textureNodes(m, fs.samplers, cache, builder)];
  return { vertex: vs.fns[0](vargs), color: fs.fns[0](fargs), linear: fs.linear };
}

export class ShaderMaterial extends NodeMaterial {
  static get type() {
    return 'ShaderMaterial';
  }

  constructor(parameters) {
    super();
    this.isShaderMaterial = true;
    this.type = 'ShaderMaterial';
    this.defines = {};
    this.uniforms = {};
    this.uniformsGroups = [];
    this.vertexShader = VERTEX;
    this.fragmentShader = FRAGMENT;
    this.linewidth = 1;
    this.wireframe = false;
    this.wireframeLinewidth = 1;
    this.fog = false;
    this.lights = false;
    this.clipping = false;
    this.extensions = { clipCullDistance: false, multiDraw: false };
    this.glslVersion = null;
    this.index0AttributeName = undefined;
    this.uniformsNeedUpdate = false;
    this.setValues(parameters);
  }

  // Like WebGL's ShaderMaterial.copy: clones get their own uniforms (values deep-cloned).
  copy(source) {
    super.copy(source);
    this.fragmentShader = source.fragmentShader;
    this.vertexShader = source.vertexShader;
    this.uniforms = cloneUniforms(source.uniforms);
    this.defines = Object.assign({}, source.defines);
    this.wireframe = source.wireframe;
    this.wireframeLinewidth = source.wireframeLinewidth;
    this.fog = source.fog;
    this.lights = source.lights;
    this.clipping = source.clipping;
    this.extensions = Object.assign({}, source.extensions);
    this.glslVersion = source.glslVersion;
    return this;
  }

  // Shader sources are already part of three's material key; defines and how textures are sampled
  // change the generated code too.
  customProgramCacheKey() {
    const tex = Object.entries(this.uniforms).map(([n, u]) => (u?.value?.isTexture ? `${n}:${u.value.minFilter}:${u.value.magFilter}:${u.value.type}:${u.value.wrapS}` : ''));
    return [super.customProgramCacheKey(), JSON.stringify(this.defines), ...tex].join('\0');
  }

  setup(builder) {
    // Texture filterability/wrap decide how sampler2D reads are generated, so they are part of the key.
    const tex = Object.keys(this.uniforms).map((n) => (this.uniforms[n]?.value?.isTexture ? `${n}:${nearest(this, n, builder)}:${this.uniforms[n].value.wrapS}` : ''));
    const key = [this.vertexShader, this.fragmentShader, JSON.stringify(this.defines), ...tex].join('\0');
    if (this._appaGlsl?.key !== key) {
      try {
        this._appaGlsl = { key, ...build(this, builder) };
      } catch (e) {
        failure ??= e;
        throw e;
      }
    }
    const { vertex, color, linear } = this._appaGlsl;
    // WebGL writes a ShaderMaterial's output to the canvas as-is; WebGPURenderer encodes the
    // frame to sRGB at the end, so undo that unless the shader asked for it (colorspace_fragment).
    const r = builder.renderer;
    const rt = r.getRenderTarget(); // the renderer's own output target while drawing to the canvas
    const encoded = !linear && (rt === null || rt.isPostProcessingRenderTarget === true) && r.outputColorSpace === SRGBColorSpace;
    this.vertexNode = vertex;
    this.fragmentNode = encoded ? vec4(sRGBTransferEOTF(color.rgb), color.a) : color;
    return super.setup(builder);
  }
}

export class RawShaderMaterial extends ShaderMaterial {
  static get type() {
    return 'RawShaderMaterial';
  }

  constructor(parameters) {
    super(parameters);
    this.isRawShaderMaterial = true;
    this.type = 'RawShaderMaterial';
  }
}

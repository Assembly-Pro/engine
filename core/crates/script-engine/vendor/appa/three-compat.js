// What `import ... from 'three'` resolves to: the WebGPU build, WebGLRenderer and
// WebGLCubeRenderTarget mapped onto it (./webgl.js), plus the five names that exist only in
// three's WebGL build. Those fail with a clear message when used, instead of a bare
// "does not provide an export named ..." at import time or "is not a constructor".
export * from '../three/build/three.webgpu.js';
// GLSL materials translated to WGSL (glsl-shaders lane); these shadow the WebGPU build's classes.
export { RawShaderMaterial, ShaderMaterial } from './glsl.js';
export { WebGLRenderer, WebGLCubeRenderTarget } from './webgl.js';

const why = 'There is no WebGL in the 3D engine; use node materials / TSL (or the ShaderPass shaders EffectComposer supports) instead.';

function webglOnlyClass(name) {
  return class {
    constructor() {
      throw new Error(`THREE.${name} is WebGL-only. ${why}`);
    }
  };
}

function webglOnlyObject(name) {
  return new Proxy({}, {
    get(_target, key) {
      throw new Error(`THREE.${name}.${String(key)} is WebGL-only (GLSL shader chunks and uniforms). ${why}`);
    },
  });
}

export const WebGLUtils = webglOnlyClass('WebGLUtils');
export const ShaderChunk = webglOnlyObject('ShaderChunk');
export const ShaderLib = webglOnlyObject('ShaderLib');
export const UniformsLib = webglOnlyObject('UniformsLib');
export const UniformsUtils = webglOnlyObject('UniformsUtils');

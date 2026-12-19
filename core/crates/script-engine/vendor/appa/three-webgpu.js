// What `import ... from 'three/webgpu'` resolves to: the WebGPU build with the GLSL materials
// (glsl-shaders lane), so WebGPURenderer-style code using ShaderMaterial renders instead of black.
export * from '../three/build/three.webgpu.js';
export { RawShaderMaterial, ShaderMaterial } from './glsl.js';

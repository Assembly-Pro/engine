// Shadertoy port: RawShaderMaterial (GLSL3, in/out), iTime/iResolution, mainImage(fragColor,
// fragCoord) driven by gl_FragCoord, on a full-screen quad with an orthographic camera.
import * as THREE from 'three';

let renderer, scene, camera, mat;

export async function setup(api) {
  renderer = new THREE.WebGPURenderer({ canvas: api.canvas });
  renderer.setSize(api.width, api.height, false);
  await renderer.init();
  scene = new THREE.Scene();
  camera = new THREE.OrthographicCamera(-1, 1, 1, -1, 0, 1);
  mat = new THREE.RawShaderMaterial({
    glslVersion: THREE.GLSL3,
    uniforms: { iTime: { value: 0 }, iResolution: { value: new THREE.Vector3(api.width, api.height, 1) } },
    vertexShader: /* glsl */ `#version 300 es
      in vec3 position;
      void main() { gl_Position = vec4(position, 1.0); }`,
    fragmentShader: /* glsl */ `#version 300 es
      precision highp float;
      uniform float iTime;
      uniform vec3 iResolution;
      out vec4 outColor;
      void mainImage(out vec4 fragColor, in vec2 fragCoord) {
        vec2 uv = (fragCoord * 2.0 - iResolution.xy) / iResolution.y;
        float d = length(uv);
        vec3 col = 0.5 + 0.5 * cos(iTime + uv.xyx + vec3(0.0, 2.0, 4.0));
        col *= smoothstep(0.02, 0.0, abs(sin(d * 8.0 - iTime * 2.0) / 8.0));
        // Bright band at the bottom: proves gl_FragCoord.y starts at the bottom, like WebGL.
        if (fragCoord.y < 20.0) col = vec3(1.0, 1.0, 0.0);
        fragColor = vec4(col, 1.0);
      }
      void main() { mainImage(outColor, gl_FragCoord.xy); }`,
  });
  scene.add(new THREE.Mesh(new THREE.PlaneGeometry(2, 2), mat));
}

export function render(frame, api) {
  mat.uniforms.iTime.value = api.time;
  renderer.render(scene, camera);
}

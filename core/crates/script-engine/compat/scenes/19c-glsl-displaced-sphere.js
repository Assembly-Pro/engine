// Displaced sphere: noise in the vertex shader (positions + normals), varyings, normalMatrix and
// cameraPosition, simple lighting in the fragment shader, next to a standard lit mesh.
import * as THREE from 'three';

let renderer, scene, camera, blob;

export async function setup(api) {
  renderer = new THREE.WebGPURenderer({ canvas: api.canvas, antialias: true });
  renderer.setSize(api.width, api.height, false);
  await renderer.init();
  scene = new THREE.Scene();
  scene.background = new THREE.Color(0x0b0d12);
  camera = new THREE.PerspectiveCamera(45, api.width / api.height, 0.1, 100);
  camera.position.set(0, 0.3, 4);
  camera.lookAt(0, 0, 0);
  scene.add(new THREE.DirectionalLight(0xffffff, 2));
  const box = new THREE.Mesh(new THREE.BoxGeometry(0.6, 0.6, 0.6), new THREE.MeshStandardMaterial({ color: 0x44aa88 }));
  box.position.set(1.7, -0.6, 0);
  scene.add(box);
  blob = new THREE.Mesh(
    new THREE.IcosahedronGeometry(1, 48),
    new THREE.ShaderMaterial({
      uniforms: { uTime: { value: 0 }, uAmp: { value: 0.25 }, uLightDir: { value: new THREE.Vector3(1, 1, 1).normalize() } },
      vertexShader: /* glsl */ `
        uniform float uTime;
        uniform float uAmp;
        varying vec3 vNormal;
        varying vec3 vWorldPos;
        varying float vDisp;
        float wave(vec3 p) { return sin(p.x * 4.0 + uTime * 2.0) * cos(p.y * 3.0 + uTime) * sin(p.z * 5.0 - uTime * 1.5); }
        void main() {
          float d = wave(position) * uAmp;
          vDisp = d;
          vec3 displaced = position + normal * d;
          vNormal = normalize(normalMatrix * normal);
          vec4 world = modelMatrix * vec4(displaced, 1.0);
          vWorldPos = world.xyz;
          gl_Position = projectionMatrix * viewMatrix * world;
        }`,
      fragmentShader: /* glsl */ `
        uniform vec3 uLightDir;
        varying vec3 vNormal;
        varying vec3 vWorldPos;
        varying float vDisp;
        void main() {
          vec3 n = normalize(vNormal);
          float diff = max(dot(n, uLightDir), 0.0);
          vec3 viewDir = normalize(cameraPosition - vWorldPos);
          float rim = pow(1.0 - max(dot(viewDir, n), 0.0), 3.0);
          vec3 base = mix(vec3(0.2, 0.3, 0.9), vec3(1.0, 0.4, 0.6), vDisp * 2.0 + 0.5);
          gl_FragColor = vec4(base * (0.25 + diff) + rim * 0.6, 1.0);
        }`,
    }),
  );
  scene.add(blob);
}

export function render(frame, api) {
  blob.material.uniforms.uTime.value = api.time;
  blob.rotation.y = api.time * 0.4;
  renderer.render(scene, camera);
}

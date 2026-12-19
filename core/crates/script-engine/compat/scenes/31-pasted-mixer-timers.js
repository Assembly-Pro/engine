// Pasted browser code with a keyframed AnimationMixer advanced by THREE.Timer deltas inside
// setAnimationLoop, OrbitControls autoRotate, and setInterval spawning random cubes over time.
import * as THREE from 'three';
import { OrbitControls } from 'three/addons/controls/OrbitControls.js';

const scene = new THREE.Scene();
scene.background = new THREE.Color(0x202028);
const camera = new THREE.PerspectiveCamera(50, innerWidth / innerHeight, 0.1, 100);
camera.position.set(5, 4, 7);
const renderer = new THREE.WebGPURenderer({ antialias: true });
renderer.setSize(innerWidth, innerHeight);
document.body.appendChild(renderer.domElement);
const controls = new OrbitControls(camera, renderer.domElement);
controls.autoRotate = true;
controls.autoRotateSpeed = 6;

scene.add(new THREE.HemisphereLight(0xffffff, 0x334455, 2));
const ball = new THREE.Mesh(new THREE.SphereGeometry(0.6, 32, 16), new THREE.MeshStandardMaterial({ color: 0xff7744 }));
scene.add(ball);
const bounce = new THREE.AnimationClip('bounce', 1, [
  new THREE.VectorKeyframeTrack('.position', [0, 0.5, 1], [0, 0, 0, 0, 2, 0, 0, 0, 0]),
]);
const mixer = new THREE.AnimationMixer(ball);
mixer.clipAction(bounce).play();

const cubes = new THREE.Group();
scene.add(cubes);
setInterval(() => {
  const c = new THREE.Mesh(
    new THREE.BoxGeometry(0.4, 0.4, 0.4),
    new THREE.MeshStandardMaterial({ color: new THREE.Color().setHSL(Math.random(), 0.8, 0.6) }),
  );
  c.position.set((Math.random() - 0.5) * 6, 0, (Math.random() - 0.5) * 6);
  cubes.add(c);
}, 200);

const timer = new THREE.Timer();
renderer.setAnimationLoop((t) => {
  timer.update(t);
  mixer.update(timer.getDelta());
  cubes.children.forEach((c) => (c.rotation.y += 0.05));
  controls.update();
  renderer.render(scene, camera);
});

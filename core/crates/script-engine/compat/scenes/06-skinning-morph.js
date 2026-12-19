// SkinnedMesh with a 3-bone skeleton plus a morph target, both driven by AnimationClips through
// one AnimationMixer (the pattern behind every rigged character).
import * as THREE from 'three';

let renderer, scene, camera, mixer;

export async function setup(api) {
  renderer = new THREE.WebGPURenderer({ canvas: api.canvas, antialias: true });
  renderer.setSize(api.width, api.height, false);
  await renderer.init();
  scene = new THREE.Scene();
  scene.background = new THREE.Color(0x1d1d24);
  camera = new THREE.PerspectiveCamera(45, api.width / api.height, 0.1, 100);
  camera.position.set(0, 0, 9);
  scene.add(new THREE.HemisphereLight(0xffffff, 0x444444, 1.5));
  const d = new THREE.DirectionalLight(0xffffff, 2);
  d.position.set(2, 4, 5);
  scene.add(d);

  // Skinned tube
  const height = 4, segs = 12;
  const geo = new THREE.CylinderGeometry(0.4, 0.4, height, 16, segs, true);
  const p = geo.attributes.position;
  const skinIndex = [], skinWeight = [];
  for (let i = 0; i < p.count; i++) {
    const y = p.getY(i) + height / 2;
    const seg = Math.min(1, Math.floor(y / (height / 2)));
    const w = (y % (height / 2)) / (height / 2);
    skinIndex.push(seg, seg + 1, 0, 0);
    skinWeight.push(1 - w, w, 0, 0);
  }
  geo.setAttribute('skinIndex', new THREE.Uint16BufferAttribute(skinIndex, 4));
  geo.setAttribute('skinWeight', new THREE.Float32BufferAttribute(skinWeight, 4));
  const bones = [new THREE.Bone(), new THREE.Bone(), new THREE.Bone()];
  bones.forEach((b, i) => (b.name = `bone${i}`));
  bones[0].position.y = -height / 2;
  bones[1].position.y = height / 2;
  bones[2].position.y = height / 2;
  bones[0].add(bones[1]);
  bones[1].add(bones[2]);
  const skinned = new THREE.SkinnedMesh(geo, new THREE.MeshStandardMaterial({ color: 0x66ccaa, side: THREE.DoubleSide }));
  skinned.add(bones[0]);
  skinned.bind(new THREE.Skeleton(bones));
  skinned.position.x = -2;
  scene.add(skinned);

  // Morph target box
  const box = new THREE.BoxGeometry(2, 2, 2, 8, 8, 8);
  const sphere = [];
  const v = new THREE.Vector3();
  for (let i = 0; i < box.attributes.position.count; i++) {
    v.fromBufferAttribute(box.attributes.position, i).normalize().multiplyScalar(1.3);
    sphere.push(v.x, v.y, v.z);
  }
  box.morphAttributes.position = [new THREE.Float32BufferAttribute(sphere, 3)];
  const morph = new THREE.Mesh(box, new THREE.MeshStandardMaterial({ color: 0xff8844 }));
  morph.name = 'morph';
  morph.position.x = 2.5;
  scene.add(morph);

  const q = (a) => new THREE.Quaternion().setFromAxisAngle(new THREE.Vector3(0, 0, 1), a).toArray();
  const clip = new THREE.AnimationClip('wave', 2, [
    new THREE.QuaternionKeyframeTrack('bone1.quaternion', [0, 1, 2], [...q(-0.6), ...q(0.6), ...q(-0.6)]),
    new THREE.QuaternionKeyframeTrack('bone2.quaternion', [0, 1, 2], [...q(-0.6), ...q(0.6), ...q(-0.6)]),
    new THREE.NumberKeyframeTrack('morph.morphTargetInfluences[0]', [0, 1, 2], [0, 1, 0]),
  ]);
  mixer = new THREE.AnimationMixer(scene);
  mixer.clipAction(clip).play();
}

export function render(frame, api) {
  mixer.setTime(api.time % 2);
  renderer.render(scene, camera);
}

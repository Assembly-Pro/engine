// Pasted classic script (<script src="three.min.js"> then inline code): no imports, a global
// THREE, `var`s, a random starfield, and setAnimationLoop driven by performance.now()/Date.now().
var scene = new THREE.Scene();
var camera = new THREE.PerspectiveCamera(70, innerWidth / innerHeight, 0.1, 1000);
camera.position.z = 30;
var renderer = new THREE.WebGPURenderer();
renderer.setSize(innerWidth, innerHeight);
document.body.appendChild(renderer.domElement);

var positions = [];
for (var i = 0; i < 3000; i++) {
  positions.push((Math.random() - 0.5) * 200, (Math.random() - 0.5) * 200, (Math.random() - 0.5) * 200);
}
var geometry = new THREE.BufferGeometry();
geometry.setAttribute('position', new THREE.Float32BufferAttribute(positions, 3));
var stars = new THREE.Points(geometry, new THREE.PointsMaterial({ color: 0xffffff, size: 0.7 }));
scene.add(stars);

var ring = new THREE.Mesh(new THREE.TorusGeometry(8, 0.6, 16, 100), new THREE.MeshNormalMaterial());
scene.add(ring);

var start = Date.now();
var last = performance.now();
renderer.setAnimationLoop(function () {
  var now = performance.now();
  var dt = (now - last) / 1000;
  last = now;
  stars.rotation.y += dt * 0.2;
  ring.rotation.x = (Date.now() - start) / 1000;
  camera.position.z -= dt * 3;
  renderer.render(scene, camera);
});

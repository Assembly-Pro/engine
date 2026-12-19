// no time function: a step per animation frame (the page's own loop), drawn into a canvas
let frame = 0;
const ctx = document.getElementById('c').getContext('2d');
function loop() {
  ctx.fillStyle = '#000'; ctx.fillRect(0, 0, 160, 90);
  ctx.fillStyle = '#ff0000'; ctx.fillRect(frame * 10, 30, 20, 20);
  document.getElementById('n').textContent = String(frame);
  frame++;
  requestAnimationFrame(loop);
}
requestAnimationFrame(loop);

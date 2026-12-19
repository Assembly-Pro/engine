// Pasted Canvas-2D loop that looks its <canvas id="c"> up by id.
const canvas = document.getElementById('c');
const ctx = canvas.getContext('2d');
canvas.width = innerWidth; canvas.height = innerHeight;
let x = 0;
function loop() { ctx.fillStyle = '#000'; ctx.fillRect(0, 0, canvas.width, canvas.height); ctx.fillStyle = '#f00'; ctx.fillRect(x, 20, 30, 30); x += 3; requestAnimationFrame(loop); }
loop();

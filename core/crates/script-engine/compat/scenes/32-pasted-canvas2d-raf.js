// Pasted Canvas-2D animation: a canvas made with createElement, bouncing balls with random
// velocities, trails from a translucent fillRect each frame, requestAnimationFrame(loop).
const canvas = document.createElement('canvas');
canvas.width = window.innerWidth;
canvas.height = window.innerHeight;
document.body.appendChild(canvas);
const ctx = canvas.getContext('2d');

const balls = Array.from({ length: 24 }, () => ({
  x: Math.random() * canvas.width,
  y: Math.random() * canvas.height,
  vx: (Math.random() - 0.5) * 12,
  vy: (Math.random() - 0.5) * 12,
  r: 6 + Math.random() * 14,
  color: `rgb(${(Math.random() * 255) | 0}, ${(Math.random() * 255) | 0}, 220)`,
}));

ctx.fillStyle = '#000000';
ctx.fillRect(0, 0, canvas.width, canvas.height);

function loop() {
  ctx.fillStyle = 'rgba(0, 0, 0, 0.15)';
  ctx.fillRect(0, 0, canvas.width, canvas.height);
  for (const b of balls) {
    b.x += b.vx;
    b.y += b.vy;
    if (b.x < b.r || b.x > canvas.width - b.r) b.vx *= -1;
    if (b.y < b.r || b.y > canvas.height - b.r) b.vy *= -1;
    ctx.fillStyle = b.color;
    ctx.beginPath();
    ctx.arc(b.x, b.y, b.r, 0, Math.PI * 2);
    ctx.fill();
  }
  requestAnimationFrame(loop);
}
requestAnimationFrame(loop);

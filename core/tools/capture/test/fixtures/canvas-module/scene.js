// A Canvas 2D graphic as a Node module: drawFrame(ctx, t) draws the frame at t seconds.
function drawFrame(ctx, t) {
  ctx.fillStyle = '#102030';
  ctx.fillRect(0, 0, 320, 180);
  ctx.fillStyle = '#ffcc00';
  ctx.fillRect(20 + 100 * t, 60, 40, 40);
  ctx.fillStyle = '#ffffff';
  ctx.font = 'bold 20px sans-serif';
  ctx.fillText('Hello', 20, 40);
}
module.exports = { drawFrame };

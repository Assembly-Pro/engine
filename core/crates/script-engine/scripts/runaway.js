// Infinite loop at frame 3: the engine must stop it and report "failed at frame 3".
export function render(frame, api) {
  const ctx = api.canvas.getContext('2d');
  ctx.fillRect(0, 0, 10, 10);
  if (frame === 3) { while (true) {} }
}

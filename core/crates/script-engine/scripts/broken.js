// Throws at frame 5.
export function render(frame, api) {
  api.canvas.getContext('2d').fillRect(0, 0, 10, 10);
  if (frame === 5) notDefinedAnywhere();
}

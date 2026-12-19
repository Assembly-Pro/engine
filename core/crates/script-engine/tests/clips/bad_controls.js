export const controls = {
  speed: { type: 'number', default: 9, min: 0, max: 5 },
  tint: { type: 'colour', default: '#ff0000' },
  mode: { type: 'choice', default: 'c', options: ['a', 'b'] },
  size: { type: 'number', defualt: 1 },
  at: { type: 'point', default: [1] },
  '2x': 1,
};
export function render(frame, ctx) {}

import {Rect, makeScene2D} from '@motion-canvas/2d';
import {createRef, linear} from '@motion-canvas/core';
export default makeScene2D(function* (view) {
  const box = createRef<Rect>();
  view.add(<Rect ref={box} x={-100} size={40} fill="red" />);
  yield* box().position.x(100, 0.8, linear);
});

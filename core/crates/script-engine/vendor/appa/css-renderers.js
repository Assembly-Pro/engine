// `three/addons/renderers/CSS2DRenderer.js` and `CSS3DRenderer.js` resolve here: the unmodified
// three.js renderers, which also hand their domElement to the host each time they render, so the
// labels are drawn into the frame (js/dom.js, src/dom.rs).
import { CSS2DObject, CSS2DRenderer as CSS2D } from '../three/addons/renderers/CSS2DRenderer.js';
import { CSS3DObject, CSS3DSprite, CSS3DRenderer as CSS3D } from '../three/addons/renderers/CSS3DRenderer.js';

const drawn = (Base) =>
  class extends Base {
    constructor(parameters) {
      super(parameters);
      this.domElement.__appaLabels = true; // drawn into the frame, not page HTML (js/compat.js htmlShown)
      const render = this.render;
      this.render = (scene, camera) => {
        render.call(this, scene, camera);
        document.__appaOverlay?.(this.domElement);
      };
    }
  };

export const CSS2DRenderer = drawn(CSS2D);
export const CSS3DRenderer = drawn(CSS3D);
export { CSS2DObject, CSS3DObject, CSS3DSprite };

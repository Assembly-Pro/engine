// A host-supplied video as a Three.js texture. The engine refills it with frame n before every
// render(n), so it is always frame-accurate and the same in any render order.
import { DataTexture, RGBAFormat, SRGBColorSpace, UnsignedByteType } from 'three';

export function videoTexture(api, name) {
  const v = api.video(name);
  const tex = new DataTexture(v.data, v.width, v.height, RGBAFormat, UnsignedByteType);
  tex.colorSpace = SRGBColorSpace;
  tex.flipY = true; // host rows are top-first; three's plane UVs are bottom-first
  v.onFrame = () => { tex.needsUpdate = true; };
  return tex;
}

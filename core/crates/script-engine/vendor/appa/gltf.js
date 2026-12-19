// Load a glTF/GLB from the project assets without fetch/DOM: images are decoded natively
// (op_appa_decode_image) into DataTextures.
import { GLTFLoader } from 'three/addons/loaders/GLTFLoader.js';
import { DataTexture, RGBAFormat, UnsignedByteType } from 'three';

export function loadGLTF(api, name) {
  const bytes = api.assets.read(name);
  const loader = new GLTFLoader();
  loader.register((parser) => {
    parser.loadImageSource = async (sourceIndex) => {
      const src = parser.json.images[sourceIndex];
      const data = src.bufferView !== undefined
        ? new Uint8Array(await parser.getDependency('bufferView', src.bufferView))
        : api.assets.read(src.uri); // ponytail: no data: URIs
      const img = api.decodeImage(data);
      const tex = new DataTexture(img.data, img.width, img.height, RGBAFormat, UnsignedByteType);
      tex.needsUpdate = true;
      return tex;
    };
    return { name: 'appa_native_images' };
  });
  const ab = bytes.buffer.slice(bytes.byteOffset, bytes.byteOffset + bytes.byteLength);
  return new Promise((resolve, reject) => loader.parse(ab, '', resolve, reject));
}

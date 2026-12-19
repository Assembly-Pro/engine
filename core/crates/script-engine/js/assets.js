// Sandboxed asset loading: the browser pieces three.js loaders need (fetch, Request, Headers,
// Response, createImageBitmap, ImageBitmap, Image/document.createElementNS('img'),
// URL.createObjectURL, GPUQueue.copyExternalImageToTexture, <video> for VideoTexture), restricted
// to the project assets folder. Relative paths ("x.png", "./x.png", "/assets/x.png") and file: URLs
// are read through op_appa_asset (assets folder, then the script's folder; it enforces the roots);
// data: and blob: URLs are self-contained; network URLs and other absolute paths are denied.
import { op_appa_asset, op_appa_decode_image } from "ext:core/ops";

const ABSOLUTE = "absolute paths are blocked; use a path relative to the project assets folder";
const NO_NETWORK = "no network in Assembly Pro code; copy the file into the project assets folder and load it by its relative path";

// "./x", "/assets/x" -> "x" (the assets folder is the page root).
const assetPath = (s) => s.replace(/^\/assets\//, "").replace(/^(\.\/)+/, "");

// Decoded image pixels (ImageBitmap | Image -> { width, height, data }), kept off the public object.
const pixels = new WeakMap();
const KEY = Symbol();
let Bitmap = null;
/** Objects that can hand out their pixels (canvases) implement this: () => { width, height, data }. */
export const PIXELS = Symbol("appa.pixels");
/** Decoded pixels of an Image / ImageBitmap (never change while the object lives), else undefined. */
export const imagePixels = (src) => pixels.get(src);
/** An ImageBitmap of straight-alpha pixels. */
export const makeBitmap = (px) => new Bitmap(KEY, px);
// Any image source: decoded images, canvases, ImageData.
function pixelsOf(src) {
  if (pixels.has(src)) return pixels.get(src);
  if (src?.[PIXELS]) return src[PIXELS]();
  if (src instanceof globalThis.ImageData) return { width: src.width, height: src.height, data: new Uint8Array(src.data.buffer, src.data.byteOffset, src.data.length) };
  return undefined;
}

/** `openVideo(name)` is the host's api.video: footage attached to this scene, refilled per frame. */
export function installAssets(g, openVideo) {
  const { Blob, TextDecoder } = g;
  const deny = (url, why) => new TypeError(`asset access denied: ${JSON.stringify(String(url))} (${why})`);

  // ---- blob: URLs ----
  const blobs = new Map();
  let nextBlob = 0;
  g.URL.createObjectURL = (blob) => {
    if (!(blob instanceof Blob)) throw new TypeError("URL.createObjectURL expects a Blob");
    const url = `blob:appa/${++nextBlob}`;
    blobs.set(url, blob);
    return url;
  };
  g.URL.revokeObjectURL = (url) => void blobs.delete(String(url));

  // Bytes + content type for a URL, or a rejection with a clear reason.
  async function load(url) {
    const s = assetPath(String(url));
    if (s.startsWith("data:")) return decodeDataUrl(s);
    if (s.startsWith("blob:")) {
      const blob = blobs.get(s);
      if (!blob) throw new TypeError(`blob URL not found (revoked?): ${s}`);
      return { bytes: new Uint8Array(await blob.arrayBuffer()), type: blob.type };
    }
    if (/^file:/i.test(s)) return { bytes: op_appa_asset(s), type: "" };
    if (/^[a-z]:[\\/]/i.test(s) || s.startsWith("\\")) throw deny(s, ABSOLUTE);
    if (/^[a-z][a-z0-9+.-]*:/i.test(s) || s.startsWith("//")) {
      // three.js loaders swallow this rejection; report it so a missing font or model is never silent.
      console.error(`file from the web not loaded: ${s}`);
      throw deny(s, NO_NETWORK);
    }
    if (s.startsWith("/")) throw deny(s, ABSOLUTE);
    let path;
    try {
      path = decodeURIComponent(s.replace(/[?#].*$/, ""));
    } catch {
      throw deny(s, "malformed URL encoding");
    }
    return { bytes: op_appa_asset(path), type: "" };
  }

  function decodeDataUrl(s) {
    const comma = s.indexOf(",");
    if (comma < 0) throw new TypeError("malformed data: URL");
    const meta = s.slice(5, comma);
    const body = s.slice(comma + 1);
    // unescape maps %XX to char codes 0-255, i.e. raw bytes.
    const bin = meta.endsWith(";base64") ? g.atob(decodeURIComponent(body)) : unescape(body);
    const bytes = new Uint8Array(bin.length);
    for (let i = 0; i < bin.length; i++) bytes[i] = bin.charCodeAt(i);
    return { bytes, type: meta.replace(/;base64$/, "").split(";")[0] };
  }

  // ---- fetch / Request / Headers / Response (no network: assets folder only) ----
  class Headers {
    #m = new Map();
    constructor(init) {
      if (init instanceof Headers) init.forEach((v, k) => this.set(k, v));
      else if (Array.isArray(init)) for (const [k, v] of init) this.append(k, v);
      else if (init) for (const k of Object.keys(init)) this.set(k, init[k]);
    }
    get(k) { return this.#m.get(String(k).toLowerCase()) ?? null; }
    has(k) { return this.#m.has(String(k).toLowerCase()); }
    set(k, v) { this.#m.set(String(k).toLowerCase(), String(v)); }
    append(k, v) { const o = this.get(k); this.set(k, o === null ? v : `${o}, ${v}`); }
    delete(k) { this.#m.delete(String(k).toLowerCase()); }
    forEach(cb) { for (const [k, v] of this.#m) cb(v, k, this); }
    *[Symbol.iterator]() { yield* this.#m; }
  }

  class Request {
    constructor(input, init = {}) {
      this.url = input instanceof Request ? input.url : String(input);
      this.method = init.method ?? "GET";
      this.headers = new Headers(init.headers);
      this.signal = init.signal ?? null;
    }
  }

  class Response {
    #bytes;
    constructor(bytes, url, type, status = 200, statusText = "OK") {
      this.#bytes = bytes;
      this.url = url;
      this.status = status;
      this.statusText = statusText;
      this.ok = status === 200;
      this.headers = new Headers({ "content-type": type, "content-length": bytes.byteLength });
      this.body = undefined; // no streams: three's FileLoader then reads the whole body.
    }
    async arrayBuffer() { return this.#bytes.slice().buffer; }
    async blob() { return new Blob([this.#bytes], { type: this.headers.get("content-type") }); }
    async text() { return new TextDecoder().decode(this.#bytes); }
    async json() { return JSON.parse(await this.text()); }
  }

  g.Headers = Headers;
  g.Request = Request;
  g.Response = Response;
  g.fetch = async (input, init = {}) => {
    const req = input instanceof Request ? input : new Request(input, init);
    const signal = init.signal ?? req.signal;
    if (signal?.aborted) throw signal.reason ?? new DOMException("aborted", "AbortError");
    if (req.method.toUpperCase() !== "GET") throw new TypeError(`fetch: only GET is supported (got ${req.method})`);
    try {
      const { bytes, type } = await load(req.url);
      return new Response(bytes, req.url, type);
    } catch (e) {
      // Like a page server: a missing file is a 404 response (the reason rides in statusText);
      // denied URLs still reject, like a browser network error.
      if (!String(e?.message).startsWith("asset not found")) throw e;
      return new Response(new Uint8Array(), req.url, "", 404, e.message);
    }
  };

  // ---- images: decoded natively into straight-alpha RGBA ----
  const decode = (bytes) => {
    const out = op_appa_decode_image(bytes);
    const dv = new DataView(out.buffer, out.byteOffset, 8);
    return { width: dv.getUint32(0, true), height: dv.getUint32(4, true), data: out.subarray(8) };
  };

  class ImageBitmap {
    constructor(key, px) {
      if (key !== KEY) throw new TypeError("Illegal constructor");
      pixels.set(this, px);
    }
    get width() { return pixels.get(this)?.width ?? 0; }
    get height() { return pixels.get(this)?.height ?? 0; }
    close() { pixels.delete(this); }
  }
  g.ImageBitmap = Bitmap = ImageBitmap;

  g.createImageBitmap = async (source, ...rest) => {
    if (rest.length >= 4) throw new TypeError("createImageBitmap: crop rectangles are not supported");
    const opts = rest[0] ?? {};
    let px;
    if (source instanceof Blob) px = decode(new Uint8Array(await source.arrayBuffer()));
    else if ((px = pixelsOf(source))) px = { ...px, data: px.data.slice() };
    else throw new TypeError("createImageBitmap: source must be a Blob, ImageBitmap, loaded Image, canvas or ImageData");
    if (opts.imageOrientation === "flipY") px = { ...px, data: flipRows(px.data, px.width, px.height) };
    if (opts.premultiplyAlpha === "premultiply") premultiply(px.data);
    return new ImageBitmap(KEY, px);
  };

  // ponytail: media elements are not EventTargets. Listeners and on<type> get called directly,
  // and 'error' hands them the real Error (with type/target set) so the reason survives
  // ImageLoader passing the "event" on as its rejection value.
  class Media {
    #listeners = [];
    addEventListener(type, fn) { this.#listeners.push([type, fn]); }
    removeEventListener(type, fn) { this.#listeners = this.#listeners.filter(([t, f]) => t !== type || f !== fn); }
    emit(type, ev) {
      Object.assign(ev, { type, target: this, currentTarget: this });
      this[`on${type}`]?.call(this, ev);
      for (const [t, f] of [...this.#listeners]) if (t === type) f.call(this, ev);
    }
  }

  // Image element for TextureLoader/ImageLoader: setting src loads from the assets folder.
  class HTMLImageElement extends Media {
    #src = "";
    #loaded = null;
    constructor(width, height) {
      super();
      this.width = width ?? 0;
      this.height = height ?? 0;
      this.complete = false;
      this.crossOrigin = null;
      this.decoding = "auto";
      this.onload = null;
      this.onerror = null;
    }
    get naturalWidth() { return pixels.get(this)?.width ?? 0; }
    get naturalHeight() { return pixels.get(this)?.height ?? 0; }
    get src() { return this.#src; }
    set src(url) {
      this.#src = String(url);
      this.complete = false;
      this.#loaded = load(this.#src).then(({ bytes }) => decode(bytes));
      this.#loaded.then(
        (px) => {
          pixels.set(this, px);
          this.width = px.width;
          this.height = px.height;
          this.complete = true;
          this.emit("load", {});
        },
        (e) => {
          this.complete = true;
          this.emit("error", e instanceof Error ? e : new Error(String(e)));
        },
      );
    }
    // Like the browser: waits for the current src, rejects with the load error.
    decode() {
      return this.#loaded?.then(() => {}) ?? Promise.reject(new Error("image has no src"));
    }
  }
  g.HTMLImageElement = HTMLImageElement;
  g.Image = HTMLImageElement;

  // <video> for THREE.VideoTexture: src names footage the host attached to the scene (api.video),
  // and frame n always shows source frame n (requestVideoFrameCallback fires as the host refills
  // it before render(n)). Playback calls are inert: the clip clock drives the picture.
  class HTMLVideoElement extends Media {
    #src = "";
    #v = null;
    #callbacks = new Map();
    #nextCallback = 0;
    constructor() {
      super();
      Object.assign(this, { autoplay: false, loop: false, muted: false, playsInline: false, crossOrigin: null, preload: "auto", paused: true });
    }
    get src() { return this.#src; }
    set src(url) {
      if (this.#v && String(url) === this.#src) return; // same footage: frame n is already frame n
      this.#src = String(url);
      const name = assetPath(this.#src);
      if (/^[a-z][a-z0-9+.-]*:/i.test(name) || name.startsWith("//")) throw deny(name, NO_NETWORK);
      this.#v?.close(); // the host stops refilling the old footage's buffer
      this.#v = null;
      try {
        this.#v = openVideo(name);
      } catch {
        throw new TypeError(
          `<video src=${JSON.stringify(name)}>: no footage with that name is attached to this scene. Code layers play video the host decodes (api.video(name)); attach the clip to the scene, or use an image sequence.`,
        );
      }
      this.#v.onFrame = () => {
        const due = [...this.#callbacks.values()];
        this.#callbacks.clear();
        for (const cb of due) cb(g.performance.now(), { mediaTime: g.performance.now() / 1000, width: this.videoWidth, height: this.videoHeight });
      };
      Promise.resolve().then(() => ["loadedmetadata", "loadeddata", "canplay", "canplaythrough"].forEach((t) => this.emit(t, {})));
    }
    // Mutable (refilled per frame), so it hands out its frame like a canvas, never via imagePixels.
    [PIXELS]() { return this.#v ?? undefined; }
    get readyState() { return this.#v ? 4 : 0; } // HAVE_ENOUGH_DATA once src is set
    get videoWidth() { return this.#v?.width ?? 0; }
    get videoHeight() { return this.#v?.height ?? 0; }
    // The clip clock drives the picture, so the footage never ends and seeking is inert.
    get currentTime() { return g.performance.now() / 1000; }
    set currentTime(_t) {}
    get duration() { return this.#v ? Infinity : NaN; }
    play() { this.paused = false; return Promise.resolve(); }
    pause() { this.paused = true; }
    load() {}
    requestVideoFrameCallback(cb) {
      this.#callbacks.set(++this.#nextCallback, cb);
      return this.#nextCallback;
    }
    cancelVideoFrameCallback(id) { this.#callbacks.delete(id); }
  }
  g.HTMLVideoElement = HTMLVideoElement;
  if (!g.document) {
    g.document = {
      createElementNS(_ns, name) {
        if (name === "img") return new HTMLImageElement();
        if (name === "video") return new HTMLVideoElement();
        throw new TypeError(`document.createElementNS('${name}') is not available in the 3D sandbox`);
      },
      createElement(name) {
        return this.createElementNS(null, name);
      },
    };
  }

  // ---- WebGPU upload of decoded images (deno_webgpu has no copyExternalImageToTexture) ----
  g.GPUQueue.prototype.copyExternalImageToTexture = function (source, destination, copySize) {
    try {
      const px = pixelsOf(source.source);
      if (!px) throw new TypeError("source must be an ImageBitmap, a canvas, an Image loaded from the assets folder or a <video> of attached footage");
      const size = (v, i, k) => (Array.isArray(v) ? v[i] : v?.[k]);
      const w = size(copySize, 0, "width");
      const h = size(copySize, 1, "height") ?? 1;
      const ox = size(source.origin, 0, "x") ?? 0;
      const oy = size(source.origin, 1, "y") ?? 0;
      if (ox + w > px.width || oy + h > px.height) throw new RangeError("copy rectangle is outside the source image");
      const fmt = destination.texture.format;
      if (!/^(rgba8|bgra8)unorm/.test(fmt)) throw new TypeError(`unsupported destination format ${fmt}`);
      const out = new Uint8Array(w * h * 4);
      for (let y = 0; y < h; y++) {
        const sy = source.flipY ? px.height - 1 - (oy + y) : oy + y;
        const start = (sy * px.width + ox) * 4;
        out.set(px.data.subarray(start, start + w * 4), y * w * 4);
      }
      if (destination.premultipliedAlpha) premultiply(out);
      if (fmt.startsWith("bgra")) for (let i = 0; i < out.length; i += 4) [out[i], out[i + 2]] = [out[i + 2], out[i]];
      this.writeTexture(
        { texture: destination.texture, mipLevel: destination.mipLevel ?? 0, origin: destination.origin ?? [0, 0, 0] },
        out,
        { bytesPerRow: w * 4, rowsPerImage: h },
        [w, h, 1],
      );
    } catch (e) {
      // three.js swallows errors from this call; report them so a texture is never silently blank.
      console.error(`texture upload failed: ${e?.message ?? e}`);
      throw e;
    }
  };
}

function flipRows(data, w, h) {
  const out = new Uint8Array(data.length);
  const row = w * 4;
  for (let y = 0; y < h; y++) out.set(data.subarray(y * row, (y + 1) * row), (h - 1 - y) * row);
  return out;
}

function premultiply(d) {
  for (let i = 0; i < d.length; i += 4) {
    const a = d[i + 3];
    if (a === 255) continue;
    d[i] = Math.round((d[i] * a) / 255);
    d[i + 1] = Math.round((d[i + 1] * a) / 255);
    d[i + 2] = Math.round((d[i + 2] * a) / 255);
  }
}

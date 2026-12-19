# Generates the compat corpus fixtures next to the scenes (sky.hdr, crate/): python3 make_fixtures.py scenes
import math, struct, zlib, json, os, sys
out = sys.argv[1]
os.makedirs(f"{out}/crate", exist_ok=True)

# --- sky.hdr: 64x32 equirect, blue sky gradient, warm ground, one bright sun (RGBE, flat scanlines)
W, H = 64, 32
def rgbe(r, g, b):
    v = max(r, g, b)
    if v < 1e-32: return bytes(4)
    m, e = math.frexp(v)
    s = m * 256.0 / v
    return bytes([int(r * s), int(g * s), int(b * s), e + 128])
px = bytearray()
for y in range(H):
    for x in range(W):
        lat = 0.5 - (y + 0.5) / H  # +0.5 top .. -0.5 bottom
        if lat > 0: c = (0.25 + 0.5 * lat, 0.45 + 0.6 * lat, 1.0)
        else: c = (0.35, 0.25, 0.15)
        d = math.hypot(x - 16, y - 9)
        if d < 2.5: c = (40.0, 36.0, 30.0)
        px += rgbe(*c)
open(f"{out}/sky.hdr", "wb").write(b"#?RADIANCE\nFORMAT=32-bit_rle_rgbe\n\n-Y %d +X %d\n" % (H, W) + bytes(px))

# --- crate.png: 64x64 wooden crate face (brown planks, dark border), RGBA8
def png(w, h, rows):
    raw = b"".join(b"\0" + bytes(r) for r in rows)
    chunk = lambda t, d: struct.pack(">I", len(d)) + t + d + struct.pack(">I", zlib.crc32(t + d) & 0xffffffff)
    return b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", w, h, 8, 6, 0, 0, 0)) + chunk(b"IDAT", zlib.compress(raw, 9)) + chunk(b"IEND", b"")
rows = []
for y in range(64):
    r = []
    for x in range(64):
        edge = x < 6 or x > 57 or y < 6 or y > 57 or abs(x - y) < 4
        c = (90, 55, 25) if edge else ((200, 140, 70) if (y // 13) % 2 else (180, 120, 60))
        r += [*c, 255]
    rows.append(r)
open(f"{out}/crate/crate.png", "wb").write(png(64, 64, rows))

# --- crate.gltf + crate.bin: unit cube, 24 verts (pos, normal, uv), 36 indices
pos, nor, uv, idx = [], [], [], []
for axis in range(3):
    for sign in (1, -1):
        n = [0, 0, 0]; n[axis] = sign
        u = [0, 0, 0]; u[(axis + 1) % 3] = 1
        v = [0, 0, 0]; v[(axis + 2) % 3] = 1
        base = len(pos)
        for a, b in ((-1, -1), (1, -1), (1, 1), (-1, 1)):
            pos.append([0.5 * (n[i] + a * u[i] + b * v[i]) for i in range(3)])
            nor.append(n); uv.append([(a + 1) / 2, (1 - b) / 2])
        q = [base, base + 1, base + 2, base, base + 2, base + 3]
        idx += q if sign > 0 else [q[0], q[2], q[1], q[3], q[5], q[4]]
blob = b"".join(struct.pack("<3f", *p) for p in pos) + b"".join(struct.pack("<3f", *p) for p in nor) \
     + b"".join(struct.pack("<2f", *p) for p in uv) + b"".join(struct.pack("<H", i) for i in idx)
open(f"{out}/crate/crate.bin", "wb").write(blob)
n = len(pos)
gltf = {
  "asset": {"version": "2.0", "generator": "script-engine compat fixture"},
  "scene": 0, "scenes": [{"nodes": [0]}], "nodes": [{"mesh": 0, "name": "Crate"}],
  "meshes": [{"primitives": [{"attributes": {"POSITION": 0, "NORMAL": 1, "TEXCOORD_0": 2}, "indices": 3, "material": 0}]}],
  "materials": [{"name": "Wood", "pbrMetallicRoughness": {"baseColorTexture": {"index": 0}, "metallicFactor": 0, "roughnessFactor": 0.8}}],
  "textures": [{"source": 0}], "images": [{"uri": "crate.png"}],
  "buffers": [{"byteLength": len(blob), "uri": "crate.bin"}],
  "bufferViews": [{"buffer": 0, "byteOffset": 0, "byteLength": n * 12}, {"buffer": 0, "byteOffset": n * 12, "byteLength": n * 12},
                  {"buffer": 0, "byteOffset": n * 24, "byteLength": n * 8}, {"buffer": 0, "byteOffset": n * 32, "byteLength": len(idx) * 2}],
  "accessors": [{"bufferView": 0, "componentType": 5126, "count": n, "type": "VEC3", "min": [-0.5] * 3, "max": [0.5] * 3},
                {"bufferView": 1, "componentType": 5126, "count": n, "type": "VEC3"},
                {"bufferView": 2, "componentType": 5126, "count": n, "type": "VEC2"},
                {"bufferView": 3, "componentType": 5123, "count": len(idx), "type": "SCALAR"}],
}
open(f"{out}/crate/crate.gltf", "w").write(json.dumps(gltf, indent=1) + "\n")

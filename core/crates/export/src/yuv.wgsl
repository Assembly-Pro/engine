// The compositor's sRGB output (Rgba8Unorm codes) as BT.709 limited-range Y'CbCr for the
// encoder, with the CPU conversions' math (`assembly_export::rgba_to_yuv420_8` /
// `rgba_to_yuv422_10`: B'-Y' and R'-Y' per pixel, averaged over the chroma block):
// - `nv12`: 8-bit 4:2:0, the Y plane then interleaved Cb Cr rows. One invocation converts a 4x2
//   block: two u32 words of Y and one of Cb Cr (width % 4 == 0, height % 2 == 0).
// - `p210`: 10-bit 4:2:2 in the high bits of little-endian 16-bit words, the Y plane then
//   interleaved Cb Cr rows. One invocation converts a horizontal pair: one u32 of Y, one of
//   Cb Cr (width % 2 == 0).

struct Size {
    w: u32,
    h: u32,
}

@group(0) @binding(0) var src: texture_2d<f32>;
@group(0) @binding(1) var<storage, read_write> dst: array<u32>;
@group(0) @binding(2) var<uniform> size: Size;

// Rust's f32::round (half away from zero) for these positive values, then clamp
fn code(v: f32, lo: f32, hi: f32) -> u32 {
    return u32(clamp(floor(v + 0.5), lo, hi));
}

fn px(x: u32, y: u32) -> vec3<f32> {
    return textureLoad(src, vec2<i32>(i32(x), i32(y)), 0).rgb;
}

fn luma(c: vec3<f32>) -> f32 {
    return 0.2126 * c.r + 0.7152 * c.g + 0.0722 * c.b;
}

@compute @workgroup_size(8, 8)
fn nv12(@builtin(global_invocation_id) id: vec3<u32>) {
    let x0 = id.x * 4u;
    let y0 = id.y * 2u;
    if (x0 >= size.w || y0 >= size.h) {
        return;
    }
    var cb = vec2<f32>(0.0, 0.0);
    var cr = vec2<f32>(0.0, 0.0);
    for (var dy = 0u; dy < 2u; dy++) {
        var word = 0u;
        for (var dx = 0u; dx < 4u; dx++) {
            let c = px(x0 + dx, y0 + dy);
            let y = luma(c);
            word |= code(16.0 + 219.0 * y, 1.0, 254.0) << (8u * dx);
            let k = dx / 2u;
            cb[k] += (c.b - y) / 1.8556;
            cr[k] += (c.r - y) / 1.5748;
        }
        dst[((y0 + dy) * size.w + x0) / 4u] = word;
    }
    let uv = code(128.0 + 224.0 * cb[0] / 4.0, 1.0, 254.0) | (code(128.0 + 224.0 * cr[0] / 4.0, 1.0, 254.0) << 8u)
        | (code(128.0 + 224.0 * cb[1] / 4.0, 1.0, 254.0) << 16u) | (code(128.0 + 224.0 * cr[1] / 4.0, 1.0, 254.0) << 24u);
    dst[(size.w * size.h + (y0 / 2u) * size.w + x0) / 4u] = uv;
}

@compute @workgroup_size(8, 8)
fn p210(@builtin(global_invocation_id) id: vec3<u32>) {
    let x0 = id.x * 2u;
    let y = id.y;
    if (x0 >= size.w || y >= size.h) {
        return;
    }
    let a = px(x0, y);
    let b = px(x0 + 1u, y);
    let ya = luma(a);
    let yb = luma(b);
    let i = (y * size.w + x0) / 2u;
    dst[i] = (code(64.0 + 876.0 * ya, 4.0, 1019.0) << 6u) | (code(64.0 + 876.0 * yb, 4.0, 1019.0) << 22u);
    let u = ((a.b - ya) / 1.8556 + (b.b - yb) / 1.8556) * 0.5;
    let v = ((a.r - ya) / 1.5748 + (b.r - yb) / 1.5748) * 0.5;
    dst[size.w * size.h / 2u + i] = (code(512.0 + 896.0 * u, 4.0, 1019.0) << 6u) | (code(512.0 + 896.0 * v, 4.0, 1019.0) << 22u);
}

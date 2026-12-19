// Text and shape layers rasterised here (`vector.rs`; geometry from assembly-motion-render's `vector`
// module): each pixel's exact-area coverage of its draws' line segments, painted and composited
// in one pass, matching the CPU's direct path (`assembly_motion_path::coverage::fill`, the shapes'
// `paint`, text's `raster_pass` + `blit`, the buffer's quantisation, then `warp_blend` of the
// whole-pixel placed buffer) to float rounding.
//
// `data`: [draw count, draws (12 values each: colour rgba, opacity, rect x0, y0, w, h, first
// segment value index, segment count, flags: 1 even-odd, 2 text smoothing), segments (x0, y0,
// x1, y1 relative to their draw's rect)].

// Signed contribution of segment `s` to the coverage of pixel (`lx`, `ly`) (rect-local): the
// area of the pixel right of the segment within its row, by the segment's winding. Summed over a
// closed path this is the CPU accumulation buffer's running sum at that pixel.
fn vec_seg_cov(lx: f32, ly: f32, s: vec4<f32>) -> f32 {
    var p0 = s.xy;
    var p1 = s.zw;
    if (p0.y == p1.y) {
        return 0.0;
    }
    var dir = 1.0;
    if (p0.y > p1.y) {
        let t = p0;
        p0 = p1;
        p1 = t;
        dir = -1.0;
    }
    let ya = max(p0.y, ly);
    let yb = min(p1.y, ly + 1.0);
    if (ya >= yb) {
        return 0.0;
    }
    let dxdy = (p1.x - p0.x) / (p1.y - p0.y);
    let xa = p0.x + (ya - p0.y) * dxdy - lx;
    let xb = p0.x + (yb - p0.y) * dxdy - lx;
    let lo = min(xa, xb);
    let hi = max(xa, xb);
    if (lo >= 1.0) {
        return 0.0;
    }
    let dy = (yb - ya) * dir;
    if (hi <= 0.0) {
        return dy;
    }
    let len = hi - lo;
    if (len < 1e-6) {
        return dy * clamp(1.0 - 0.5 * (lo + hi), 0.0, 1.0);
    }
    // The fraction of the pixel right of the edge is 1 left of the pixel, 1 - u across it and
    // 0 right of it (u = x - lx); x is linear in y, so average it piece by piece.
    let left = max(min(hi, 0.0) - lo, 0.0);
    let l1 = max(lo, 0.0);
    let h1 = min(hi, 1.0);
    let mid = max(h1 - l1, 0.0) * (1.0 - 0.5 * (l1 + h1));
    return dy * (left + mid) / len;
}

// The layer buffer's pixel (`bx`, `by`): its draws painted bottom first, quantised to `levels`.
fn vec_layer_px(bx: i32, by: i32, levels: f32, gamma: f32) -> vec4<f32> {
    var px = vec4<f32>(0.0);
    let n = u32(data[0]);
    for (var i = 0u; i < n; i++) {
        let d = 1u + i * 12u;
        let lx = bx - i32(data[d + 5u]);
        let ly = by - i32(data[d + 6u]);
        if (lx < 0 || ly < 0 || lx >= i32(data[d + 7u]) || ly >= i32(data[d + 8u])) {
            continue;
        }
        let first = u32(data[d + 9u]);
        let count = u32(data[d + 10u]);
        let flags = u32(data[d + 11u]);
        var sum = 0.0;
        for (var k = 0u; k < count; k++) {
            let j = first + k * 4u;
            sum += vec_seg_cov(f32(lx), f32(ly), vec4<f32>(data[j], data[j + 1u], data[j + 2u], data[j + 3u]));
        }
        let s = abs(sum);
        var c = min(s, 1.0);
        if ((flags & 1u) != 0u) {
            let f = s % 2.0;
            c = select(f, 2.0 - f, f > 1.0);
        }
        if (c < 1e-6) {
            c = 0.0;
        } else if (c > 1.0 - 1e-6) {
            c = 1.0;
        }
        if ((flags & 2u) != 0u && c > 0.0 && c < 1.0) {
            c = pow(c, gamma);
        }
        if (c <= 0.0) {
            continue;
        }
        let col = vec4<f32>(data[d], data[d + 1u], data[d + 2u], data[d + 3u]);
        let a = c * data[d + 4u] * col.w;
        if (a <= 0.0) {
            continue;
        }
        px = vec4<f32>(col.xyz * a, a) + px * (1.0 - a);
    }
    if (levels > 0.0) {
        px = quantize_px(px, levels);
    }
    return px;
}

// Rasterise a layer and blend it onto `aux` (warp_blend at a whole-pixel offset).
// u[0] = (mode, -, seed); u[1].xy = offset of `out` in the comp; u[2] = buffer origin in the
// comp (x, y as i32 bits) and size; f[3] = (opacity, -, comp levels); f[4] = (buffer levels,
// text edge gamma)
@compute @workgroup_size(16, 16)
fn vector_blend(@builtin(global_invocation_id) gid: vec3<u32>) {
    let dims = out_dims();
    let o = vec2<i32>(gid.xy);
    if (o.x >= dims.x || o.y >= dims.y) {
        return;
    }
    let x = o.x + i32(P.u[1].x);
    let y = o.y + i32(P.u[1].y);
    let mode = P.u[0].x;
    var d = textureLoad(aux, vec2<i32>(x, y), 0);
    let bx = x - bitcast<i32>(P.u[2].x);
    let by = y - bitcast<i32>(P.u[2].y);
    if (bx < 0 || by < 0 || bx >= i32(P.u[2].z) || by >= i32(P.u[2].w)) {
        store_q(o, d, P.f[3].z);
        return;
    }
    var s = vec_layer_px(bx, by, P.f[4].x, P.f[4].y);
    if (s.w <= 0.0) {
        store_q(o, d, P.f[3].z);
        return;
    }
    let op = P.f[3].x;
    if (op < 1.0) {
        s = s * op;
    }
    var n = 0.5;
    if (mode == 1u || mode == 2u) {
        n = hash_noise(u32(x), u32(y), P.u[0].z);
    }
    store_q(o, blend_pixel_at(mode, d, s, n, P.f[3].z > 0.0), P.f[3].z);
}

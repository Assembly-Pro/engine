// Colour input stage (appended to composite.wgsl, whose `u`, `tex0..2`, `sample`, `load4`,
// `linear_to_srgb` and `vs_full` it uses). One fragment per source pixel: the frame's signal →
// working linear premultiplied, with the maths of `assembly_color::InputTransform` (decode
// table, HLG OOTF, gamut matrix, BT.2390 tone map, gamut compression / desaturation, or the
// macOS-matched HDR → SDR conversion). `u` is set up with transfer = linear, so `sample` returns
// the decoded Y'CbCr → R'G'B' signal.

struct CP {
    t_dec: vec4<f32>,     // lo hi n row   (per-channel decode table)
    t_tone: vec4<f32>,    // lo hi n row   (tone map gain table)
    t_sdrtone: vec4<f32>, // lo hi n row   (macOS PQ tone map gain table)
    t_disp: vec4<f32>,    // lo hi n row   (macOS PQ display table)
    a: vec4<f32>,         // pixel stage, identity matrix, compress, sdr mode (0 none, 1 PQ, 2 HLG)
    b: vec4<f32>,         // tone src peak, tone dst peak (0: no tone map), sdr src peak, sdr dst peak
    hlg: vec4<f32>,       // OOTF luma weights, scale (0: no OOTF)
    desat: vec4<f32>,     // luma weights, on
    sdr_l: vec4<f32>,     // source luma weights (sdr)
    m0: vec4<f32>,
    m1: vec4<f32>,
    m2: vec4<f32>,
};

@group(0) @binding(5) var<uniform> cp: CP;
@group(0) @binding(6) var tables: texture_2d<f32>;

const TABLE_W: u32 = 2048u;
const REF_WHITE: f32 = 203.0;

fn tab(row: f32, i: u32) -> f32 {
    return textureLoad(tables, vec2<i32>(i32(i % TABLE_W), i32(row) + i32(i / TABLE_W)), 0).r;
}

// `DecodeTable::lookup`
fn lookup(t: vec4<f32>, v: f32) -> f32 {
    let n = u32(t.z) - 1u;
    let p = clamp((v - t.x) / (t.y - t.x), 0.0, 1.0) * f32(n);
    let i = min(u32(p), n - 1u);
    let f = p - f32(i);
    let a = tab(t.w, i);
    return a + (tab(t.w, i + 1u) - a) * f;
}

fn pq_inverse_eotf1(y: f32) -> f32 {
    let m1 = 0.15930176; let m2 = 78.84375; let c1 = 0.8359375; let c2 = 18.851563; let c3 = 18.6875;
    let p = pow(max(y, 0.0), m1);
    return pow((c1 + c2 * p) / (1.0 + c3 * p), m2);
}

// `ToneMap::gain`: EETF(nits) / nits
fn gain(t: vec4<f32>, src_peak: f32, dst_peak: f32, nits: f32) -> f32 {
    if nits >= src_peak {
        return dst_peak / max(nits, 1e-9);
    }
    return lookup(t, pq_inverse_eotf1(nits / 10000.0));
}

fn mat3(c: vec3<f32>) -> vec3<f32> {
    return vec3(dot(cp.m0.xyz, c), dot(cp.m1.xyz, c), dot(cp.m2.xyz, c));
}

fn max3(c: vec3<f32>) -> f32 { return max(max(c.r, c.g), c.b); }

// `gamut_compress`
fn compress(c: vec3<f32>) -> vec3<f32> {
    let th = 0.8; let lim = 1.25; let pw = 1.2;
    let ach = max3(c);
    if ach <= 1e-9 { return max(c, vec3(0.0)); }
    let s = (lim - th) / pow(pow((lim - th) / (1.0 - th), pw) - 1.0, 1.0 / pw);
    var o = c;
    for (var k = 0; k < 3; k++) {
        let d = (ach - c[k]) / ach;
        if d >= th {
            let x = (d - th) / s;
            let dc = th + s * x / pow(1.0 + pow(x, pw), 1.0 / pw);
            o[k] = ach - dc * ach;
        }
    }
    return o;
}

// `desaturate_into_gamut`
fn desaturate(c: vec3<f32>, l: vec3<f32>) -> vec3<f32> {
    let mn = min(min(c.r, c.g), c.b);
    if mn >= 0.0 { return c; }
    let y = dot(l, c);
    if y <= 0.0 { return vec3(0.0); }
    let t = y / (y - mn);
    return max(y + (c - y) * t, vec3(0.0));
}

// `SdrMatch::apply`
fn sdr_match(c: vec3<f32>) -> vec3<f32> {
    let y = max(dot(cp.sdr_l.xyz, c), 0.0);
    var lin: vec3<f32>;
    if u32(cp.a.w) == 1u {
        let nits = y * REF_WHITE;
        if nits <= 1e-6 { return vec3(0.0); }
        lin = c * (gain(cp.t_sdrtone, cp.b.z, cp.b.w, nits) * (REF_WHITE / 200.0));
    } else {
        let a = 0.4 * max3(c) + 0.6 * y;
        if a <= 1e-9 { return vec3(0.0); }
        lin = c * pow(a, 0.845 - 1.0);
    }
    let o = clamp(mat3(lin), vec3(0.0), vec3(1.0));
    if u32(cp.a.w) == 1u {
        return vec3(lookup(cp.t_disp, o.r), lookup(cp.t_disp, o.g), lookup(cp.t_disp, o.b));
    }
    return o;
}

// `InputTransform::apply`
fn pixel_stage(c0: vec3<f32>) -> vec3<f32> {
    if cp.a.x == 0.0 { return c0; }
    if cp.a.w != 0.0 { return sdr_match(c0); }
    var c = c0;
    if cp.hlg.w != 0.0 {
        let ys = max(dot(cp.hlg.xyz, c), 0.0);
        c = c * select(0.0, cp.hlg.w * pow(ys, 0.2), ys > 0.0);
    }
    if cp.a.y == 0.0 { c = mat3(c); }
    if cp.b.y != 0.0 {
        let m = max3(c);
        if m > 0.0 { c = c * gain(cp.t_tone, cp.b.x, cp.b.y, m * REF_WHITE); }
    }
    if cp.a.z != 0.0 { c = compress(c); }
    if cp.desat.w != 0.0 { c = desaturate(c, cp.desat.xyz); }
    return c;
}

fn decode3(v: vec3<f32>) -> vec3<f32> {
    return vec3(lookup(cp.t_dec, v.r), lookup(cp.t_dec, v.g), lookup(cp.t_dec, v.b));
}

// Output pixel → source pixel through the inverse of the uniforms' placement: the identity, or a
// turned zero-copy picture's turn (exact: its entries are 0 and ±1).
fn unplace(o: vec2<f32>) -> vec2<f32> {
    let a = u.m0.x; let b = u.m0.y; let c = u.m0.z; let d = u.m0.w;
    let q = o - u.m1.xy;
    return vec2(d * q.x - c * q.y, a * q.y - b * q.x) / (a * d - b * c);
}

@fragment
fn fs_color(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let kind = u32(u.p0.y);
    // Y'CbCr: planar (2) or biplanar (3, zero-copy hardware frames) through `sample`
    if kind == 2u || kind == 3u {
        return vec4(pixel_stage(decode3(sample(unplace(pos.xy)).rgb)), 1.0);
    }
    let c = textureLoad(tex0, vec2<i32>(pos.xy), 0);
    if kind == 0u {
        // RGBA8 sRGB texture: back to the exact 8-bit code, straight alpha (as the CPU decodes)
        let code = round(clamp(linear_to_srgb(c.rgb), vec3(0.0), vec3(1.0)) * 255.0) / 255.0;
        let l = decode3(code);
        if c.a <= 1e-6 { return vec4(l * c.a, c.a); }
        return vec4(pixel_stage(l) * c.a, c.a);
    }
    // linear premultiplied float: the pixel stage only, on straight colour
    if c.a <= 1e-6 { return c; }
    return vec4(pixel_stage(c.rgb / c.a) * c.a, c.a);
}

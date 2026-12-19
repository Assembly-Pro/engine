// Assembly Pro Engine GPU compositor: the colour stages around the layers of a non-plain sequence
// (`assembly_render::plan_color`). One full-screen pass reads a premultiplied accumulator and
// writes, in order:
//   1. display-encoded → linear (Composite in Linear Color off: the accumulator holds Normal-mixed
//      sRGB-encoded colour; `blend::decode_gamma`),
//   2. the output transform (`assembly_color::OutputTransform::apply`: BT.2390 tone mapping on
//      max(R,G,B) as a ratio, gamut matrix, desaturation into gamut), on straight colour (the
//      monitor transform, `colorman::to_display`) or on the premultiplied colour (the exporter's
//      encode, as over black),
//   3. an encoding: none (float target), sRGB for the RGBA8 monitor texture (as `fs_full`), or the
//      output colour space's signal (`OutputTransform::encode`).

struct OU {
    flags: vec4<f32>,   // decode gamma, tone, matrix, compress
    mode: vec4<f32>,    // encoding (0 none, 1 monitor sRGB, 2 SDR curve, 3 PQ, 4 HLG, 5 linear), tone source peak, tone target peak (cd/m²), stages on straight colour
    m0: vec4<f32>,      // gamut matrix rows
    m1: vec4<f32>,
    m2: vec4<f32>,
    luma: vec4<f32>,    // desaturation luma weights
};

@group(0) @binding(0) var<uniform> o: OU;
@group(0) @binding(1) var src: texture_2d<f32>;

@vertex
fn vs_full(@builtin(vertex_index) vi: u32) -> @builtin(position) vec4<f32> {
    let x = f32((vi << 1u) & 2u) * 2.0 - 1.0;
    let y = f32(vi & 2u) * 2.0 - 1.0;
    return vec4(x, y, 0.0, 1.0);
}

const REF_WHITE: f32 = 203.0;

fn srgb_to_linear(v: vec3<f32>) -> vec3<f32> {
    let lo = v / 12.92;
    let hi = pow((max(v, vec3(0.0)) + 0.055) / 1.055, vec3(2.4));
    return select(hi, lo, v <= vec3(0.04045));
}

fn linear_to_srgb(v: vec3<f32>) -> vec3<f32> {
    let hi = 1.055 * pow(max(v, vec3(0.0)), vec3(1.0 / 2.4)) - 0.055;
    return select(hi, v * 12.92, v <= vec3(0.0031308));
}

// ST 2084, normalised to 10 000 cd/m² = 1.0 (`assembly_color::pq_eotf` / `pq_inverse_eotf`).
fn pq_eotf(e: f32) -> f32 {
    let m1 = 0.15930176; let m2 = 78.84375; let c1 = 0.8359375; let c2 = 18.851563; let c3 = 18.6875;
    let p = pow(max(e, 0.0), 1.0 / m2);
    return pow(max(p - c1, 0.0) / (c2 - c3 * p), 1.0 / m1);
}

fn pq_inv(y: f32) -> f32 {
    let m1 = 0.15930176; let m2 = 78.84375; let c1 = 0.8359375; let c2 = 18.851563; let c3 = 18.6875;
    let p = pow(max(y, 0.0), m1);
    return pow((c1 + c2 * p) / (1.0 + c3 * p), m2);
}

// ITU-R BT.2390 EETF (`transform::bt2390_eetf`), nits → nits.
fn eetf(nits: f32, sp: f32, dp: f32) -> f32 {
    if dp >= sp || nits <= 0.0 {
        return min(max(nits, 0.0), max(sp, dp));
    }
    let smax = pq_inv(min(sp / 10000.0, 1.0));
    let e1 = min(pq_inv(min(nits / 10000.0, 1.0)) / smax, 1.0);
    let max_lum = pq_inv(min(dp / 10000.0, 1.0)) / smax;
    let ks = 1.5 * max_lum - 0.5;
    var e2 = e1;
    if e1 >= ks {
        let t = (e1 - ks) / (1.0 - ks);
        let t2 = t * t; let t3 = t2 * t;
        e2 = (2.0 * t3 - 3.0 * t2 + 1.0) * ks + (t3 - 2.0 * t2 + t) * (1.0 - ks) + (-2.0 * t3 + 3.0 * t2) * max_lum;
    }
    return pq_eotf(e2 * smax) * 10000.0;
}

// `ToneMap::apply`: the EETF of max(R,G,B) as a ratio on RGB.
fn tone(c: vec3<f32>) -> vec3<f32> {
    let m = max(max(c.r, c.g), c.b);
    if m <= 0.0 {
        return c;
    }
    let sp = o.mode.y; let dp = o.mode.z;
    let nits = m * REF_WHITE;
    var k = 1.0;
    if nits >= sp {
        k = dp / max(nits, 1e-9);
    } else if nits > 1e-6 {
        k = eetf(nits, sp, dp) / nits;
    }
    return c * k;
}

// `transform::desaturate_into_gamut`.
fn desaturate(c: vec3<f32>) -> vec3<f32> {
    let mn = min(min(c.r, c.g), c.b);
    if mn >= 0.0 {
        return c;
    }
    let y = dot(o.luma.xyz, c);
    if y <= 0.0 {
        return vec3(0.0);
    }
    let t = y / (y - mn);
    return max(y + (c - y) * t, vec3(0.0));
}

fn transform(c0: vec3<f32>) -> vec3<f32> {
    var c = c0;
    if o.flags.y > 0.5 { c = tone(c); }
    if o.flags.z > 0.5 { c = vec3(dot(o.m0.xyz, c), dot(o.m1.xyz, c), dot(o.m2.xyz, c)); }
    if o.flags.w > 0.5 { c = desaturate(c); }
    return c;
}

fn hlg_oetf(l: vec3<f32>) -> vec3<f32> {
    let a = 0.17883277; let b = 0.28466892; let c = 0.5599107;
    let lo = sqrt(3.0 * max(l, vec3(0.0)));
    let hi = a * log(max(12.0 * l - b, vec3(1e-9))) + c;
    return select(hi, lo, l <= vec3(1.0 / 12.0));
}

fn encode(l: vec3<f32>, mode: u32) -> vec3<f32> {
    switch mode {
        case 2u: { return clamp(sign(l) * linear_to_srgb(abs(l)), vec3(0.0), vec3(1.0)); }
        case 3u: {
            let y = max(l, vec3(0.0)) * REF_WHITE / 10000.0;
            return clamp(vec3(pq_inv(y.r), pq_inv(y.g), pq_inv(y.b)), vec3(0.0), vec3(1.0));
        }
        case 4u: {
            // BT.2100 inverse OOTF (1000 cd/m² display, γ 1.2), then the OETF
            let fd = clamp(l * (REF_WHITE / 1000.0), vec3(0.0), vec3(1.0));
            let yd = max(dot(vec3(0.2627, 0.678, 0.0593), fd), 1e-9);
            let g = pow(yd, (1.0 - 1.2) / 1.2);
            return hlg_oetf(clamp(fd * g, vec3(0.0), vec3(1.0)));
        }
        case 5u: { return clamp(l, vec3(0.0), vec3(1.0)); }
        default: { return l; }
    }
}

@fragment
fn fs_out(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let px = textureLoad(src, vec2<i32>(pos.xy), 0);
    var rgb = px.rgb;
    let a = px.a;
    if o.flags.x > 0.5 && a > 0.0 {
        rgb = srgb_to_linear(max(rgb / a, vec3(0.0))) * a;
    }
    if o.flags.y > 0.5 || o.flags.z > 0.5 || o.flags.w > 0.5 {
        if o.mode.w < 0.5 {
            rgb = transform(rgb);
        } else if a > 1e-6 {
            rgb = transform(rgb / a) * a;
        }
    }
    let mode = u32(o.mode.x);
    if mode == 1u {
        let c = clamp(rgb, vec3(0.0), vec3(1.0));
        return vec4(linear_to_srgb(c), clamp(a, 0.0, 1.0));
    }
    return vec4(encode(rgb, mode), a);
}

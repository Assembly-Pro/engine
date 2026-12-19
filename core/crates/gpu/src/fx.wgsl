// Assembly Pro Engine GPU effect stage: the standard effects of `assembly_render::gpufx::FxOp`, one
// compute pass each, reading the working image (`src`, linear premultiplied RGBA f32) and writing
// the next one (`dst`). The math mirrors `FxOp::apply` (the CPU reference) operation by
// operation; parameters arrive evaluated (keyframes, defaults and clamps applied on the CPU).

struct U {
    i0: vec4<u32>,  // op, width, height, float SDR (1: `dec` keeps super-whites)
    i1: vec4<u32>,  // integer parameters (box radius, repeat, steps, channel, rect…)
    p0: vec4<f32>,
    p1: vec4<f32>,
    p2: vec4<f32>,
    p3: vec4<f32>,
};

@group(0) @binding(0) var<uniform> u: U;
@group(0) @binding(1) var src: texture_2d<f32>;
@group(0) @binding(2) var dst: texture_storage_2d<rgba32float, write>;
// Unsharp Mask: the image before blurring.
@group(0) @binding(3) var aux: texture_2d<f32>;
// Colour grade Input / Look LUT (`fx::FxStage::lut_view`): the shaper's entries, then the cube's,
// row by row; sizes and domains in `u.p0` … `u.p3` (`fx::lut_header`). HSL Secondary's key
// plane (red channel) for the keyed correction and the keyed Unsharp (`fx::KeyRoute`).
@group(0) @binding(4) var lut_tex: texture_2d<f32>;

const OP_BRIGHTNESS_CONTRAST: u32 = 1u;
const OP_PROC_AMP: u32 = 2u;
const OP_TINT: u32 = 3u;
const OP_BLACK_WHITE: u32 = 4u;
const OP_COLOR_BALANCE: u32 = 5u;
const OP_LEAVE_COLOR: u32 = 6u;
const OP_CHANGE_TO_COLOR: u32 = 7u;
const OP_COLOR_PASS: u32 = 8u;
const OP_GAMMA: u32 = 9u;
const OP_LEVELS: u32 = 10u;
const OP_EXTRACT: u32 = 11u;
const OP_INVERT: u32 = 12u;
const OP_INVERT_ALPHA: u32 = 13u;
const OP_POSTERIZE: u32 = 14u;
const OP_ASC_CDL: u32 = 15u;
const OP_CHANNEL_MIX: u32 = 16u;
const OP_COLOR_REPLACE: u32 = 17u;
const OP_ALPHA_ADJUST: u32 = 18u;
const OP_BOX: u32 = 20u;
const OP_DIRECTIONAL: u32 = 22u;
const OP_UNSHARP: u32 = 23u;
const OP_CROP: u32 = 24u;
const OP_RESAMPLE: u32 = 25u;
const OP_HFLIP: u32 = 26u;
const OP_VFLIP: u32 = 27u;
const OP_MIRROR: u32 = 28u;
const OP_OFFSET: u32 = 29u;
const OP_LUMETRI_TONE: u32 = 30u;
const OP_LUMETRI_GRADE: u32 = 31u;
const OP_LUMETRI_HSL: u32 = 32u;
const OP_HSL_KEY: u32 = 33u;
const OP_MEDIAN: u32 = 34u;
const OP_MASK: u32 = 60u;
const OP_ULTRA_MATTE: u32 = 70u;
const OP_ULTRA_FILTER: u32 = 71u;
const OP_ULTRA_APPLY: u32 = 72u;
const OP_REGION: u32 = 61u;

fn size() -> vec2<i32> {
    return vec2<i32>(i32(u.i0.y), i32(u.i0.z));
}

fn ld(p: vec2<i32>) -> vec4<f32> {
    return textureLoad(src, p, 0);
}

// `Image::get_or_clear`
fn ld_or_clear(p: vec2<i32>) -> vec4<f32> {
    let s = size();
    if p.x < 0 || p.y < 0 || p.x >= s.x || p.y >= s.y {
        return vec4(0.0);
    }
    return textureLoad(src, p, 0);
}

// `Image::sample_bilinear`: pixel centres at +0.5, transparent outside.
fn sample_bilinear(x: f32, y: f32) -> vec4<f32> {
    let fx = x - 0.5;
    let fy = y - 0.5;
    let x0 = floor(fx);
    let y0 = floor(fy);
    let tx = fx - x0;
    let ty = fy - y0;
    let i = vec2<i32>(i32(x0), i32(y0));
    let a = ld_or_clear(i);
    let b = ld_or_clear(i + vec2(1, 0));
    let c = ld_or_clear(i + vec2(0, 1));
    let d = ld_or_clear(i + vec2(1, 1));
    let top = a + (b - a) * tx;
    let bot = c + (d - c) * tx;
    return top + (bot - top) * ty;
}

// `Image::sample_bilinear_clamped`
fn sample_clamped(x: f32, y: f32) -> vec4<f32> {
    let s = size();
    let fx = clamp(x - 0.5, 0.0, f32(s.x) - 1.0);
    let fy = clamp(y - 0.5, 0.0, f32(s.y) - 1.0);
    let x0 = i32(floor(fx));
    let y0 = i32(floor(fy));
    let x1 = min(x0 + 1, s.x - 1);
    let y1 = min(y0 + 1, s.y - 1);
    let tx = fx - f32(x0);
    let ty = fy - f32(y0);
    let a = ld(vec2(x0, y0));
    let b = ld(vec2(x1, y0));
    let c = ld(vec2(x0, y1));
    let d = ld(vec2(x1, y1));
    let top = a + (b - a) * tx;
    let bot = c + (d - c) * tx;
    return top + (bot - top) * ty;
}

// ---- colour helpers (`assembly_color`, `effects::enc` / `dec`)

fn linear_to_srgb1(v: f32) -> f32 {
    if v <= 0.0031308 {
        return v * 12.92;
    }
    return 1.055 * pow(v, 1.0 / 2.4) - 0.055;
}

fn srgb_to_linear1(v: f32) -> f32 {
    if v <= 0.04045 {
        return v / 12.92;
    }
    return pow((v + 0.055) / 1.055, 2.4);
}

fn enc(c: vec3<f32>) -> vec3<f32> {
    let m = max(c, vec3(0.0));
    return vec3(linear_to_srgb1(m.x), linear_to_srgb1(m.y), linear_to_srgb1(m.z));
}

fn dec(c: vec3<f32>) -> vec3<f32> {
    var m = clamp(c, vec3(0.0), vec3(1.0));
    if u.i0.w != 0u {
        m = clamp(c, vec3(0.0), vec3(65504.0));
    }
    return vec3(srgb_to_linear1(m.x), srgb_to_linear1(m.y), srgb_to_linear1(m.z));
}

fn luma709(c: vec3<f32>) -> f32 {
    return 0.2126 * c.x + 0.7152 * c.y + 0.0722 * c.z;
}

// `f32::powf` for x >= 0 (WGSL leaves pow(0, y) undefined).
fn powf(x: f32, y: f32) -> f32 {
    if x == 0.0 {
        if y == 0.0 {
            return 1.0;
        }
        if y > 0.0 {
            return 0.0;
        }
        return 3.0e38;
    }
    return pow(x, y);
}

// `f32::round`: halves away from zero (WGSL `round` rounds them to even).
fn round_away(x: f32) -> f32 {
    let a = abs(x);
    let f = floor(a);
    let r = select(f, f + 1.0, a - f >= 0.5);
    return select(r, -r, x < 0.0);
}

// `rem_euclid(1.0)`
// Shortest signed hue step a → b (hues in 0..1).
fn hue_step(a: f32, b: f32) -> f32 {
    let d = fract_euclid(b - a);
    return select(d, d - 1.0, d > 0.5);
}

fn fract_euclid(x: f32) -> f32 {
    return x - floor(x);
}

// `vfx::smoothstep` (not WGSL's: a degenerate edge pair divides by 1e-6)
fn smoothstep_fx(e0: f32, e1: f32, x: f32) -> f32 {
    let t = clamp((x - e0) / max(e1 - e0, 1e-6), 0.0, 1.0);
    return t * t * (3.0 - 2.0 * t);
}

fn rgb_to_hsl(c: vec3<f32>) -> vec3<f32> {
    let r = c.x; let g = c.y; let b = c.z;
    let mx = max(max(r, g), b);
    let mn = min(min(r, g), b);
    let l = (mx + mn) / 2.0;
    if abs(mx - mn) < 1e-7 {
        return vec3(0.0, 0.0, l);
    }
    let d = mx - mn;
    var s: f32;
    if l > 0.5 {
        s = d / (2.0 - mx - mn);
    } else {
        s = d / (mx + mn);
    }
    var h: f32;
    if mx == r {
        h = (g - b) / d + select(0.0, 6.0, g < b);
    } else if mx == g {
        h = (b - r) / d + 2.0;
    } else {
        h = (r - g) / d + 4.0;
    }
    return vec3(h / 6.0, s, l);
}

fn hsl_channel(p: f32, q: f32, t0: f32) -> f32 {
    let t = fract_euclid(t0);
    if t < 1.0 / 6.0 {
        return p + (q - p) * 6.0 * t;
    }
    if t < 0.5 {
        return q;
    }
    if t < 2.0 / 3.0 {
        return p + (q - p) * (2.0 / 3.0 - t) * 6.0;
    }
    return p;
}

fn hsl_to_rgb(h: f32, s: f32, l: f32) -> vec3<f32> {
    if s <= 0.0 {
        return vec3(l);
    }
    var q: f32;
    if l < 0.5 {
        q = l * (1.0 + s);
    } else {
        q = l + s - l * s;
    }
    let p = 2.0 * l - q;
    return vec3(hsl_channel(p, q, h + 1.0 / 3.0), hsl_channel(p, q, h), hsl_channel(p, q, h - 1.0 / 3.0));
}

// ---- per-pixel colour effects on straight colour (`Image::map_rgb`)

fn color_op(op: u32, c: vec3<f32>) -> vec3<f32> {
    switch op {
        case OP_BRIGHTNESS_CONTRAST: {
            let br = u.p0.x; let co = u.p0.y;
            return dec((enc(c) - 0.5) * co + 0.5 + br);
        }
        case OP_PROC_AMP: {
            let br = u.p0.x; let co = u.p0.y; let hue = u.p0.z; let sat = u.p0.w;
            var hsl = rgb_to_hsl(enc(c));
            hsl.x = fract_euclid(hsl.x + hue);
            hsl.y = clamp(hsl.y * sat, 0.0, 1.0);
            return dec((hsl_to_rgb(hsl.x, hsl.y, hsl.z) - 0.5) * co + 0.5 + br);
        }
        case OP_TINT: {
            let bl = u.p0.xyz; let wh = u.p1.xyz; let amt = u.p0.w;
            let l = linear_to_srgb1(max(luma709(c), 0.0));
            let t = bl + (wh - bl) * l;
            let e = enc(c);
            return dec(e + (t - e) * amt);
        }
        case OP_BLACK_WHITE: {
            return vec3(luma709(c));
        }
        case OP_COLOR_BALANCE: {
            let e = enc(c);
            let l = 0.2126 * e.x + 0.7152 * e.y + 0.0722 * e.z;
            let ws = (1.0 - l) * (1.0 - l);
            let wh = l * l;
            let wm = 1.0 - ws - wh;
            var o = e + u.p0.xyz * ws + u.p1.xyz * max(wm, 0.0) + u.p2.xyz * wh;
            if u.i1.x != 0u {
                let l2 = 0.2126 * o.x + 0.7152 * o.y + 0.0722 * o.z;
                o = o + (l - l2);
            }
            return dec(o);
        }
        case OP_LEAVE_COLOR: {
            let amt = u.p0.x; let kh = u.p0.y; let tol = u.p0.z; let soft = u.p0.w;
            let h = rgb_to_hsl(enc(c)).x;
            let d = min(abs(h - kh), 1.0 - abs(h - kh)) * 2.0;
            let keep = 1.0 - clamp((d - tol) / soft, 0.0, 1.0);
            let l = luma709(c);
            let k = amt * (1.0 - keep);
            return c + (l - c) * k;
        }
        case OP_CHANGE_TO_COLOR: {
            // From / To HSL in p0.xyz / p1.xyz, softness p0.w, tolerances p2.xyz (hue, lightness,
            // saturation); i1 = Change, Change By, View Correction Matte
            let fr = u.p0.xyz; let to = u.p1.xyz; let soft = u.p0.w;
            let hsl = rgb_to_hsl(enc(c));
            let d = vec3(abs(hue_step(hsl.x, fr.x)), abs(hsl.z - fr.z), abs(hsl.y - fr.y));
            let k = vec3(1.0) - clamp((d - u.p2.xyz) / soft, vec3(0.0), vec3(1.0));
            let w = k.x * k.y * k.z;
            if u.i1.z != 0u {
                return dec(vec3(w));
            }
            let sets = u.i1.y == 0u;
            let light = u.i1.x == 1u || u.i1.x == 2u;
            let sat = u.i1.x >= 2u;
            let h2 = hsl.x + w * select(hue_step(fr.x, to.x), hue_step(hsl.x, to.x), sets);
            var l2 = hsl.z;
            if light { l2 = hsl.z + w * select(to.z - fr.z, to.z - hsl.z, sets); }
            var s2 = hsl.y;
            if sat { s2 = hsl.y + w * select(to.y - fr.y, to.y - hsl.y, sets); }
            return dec(hsl_to_rgb(fract_euclid(h2), clamp(s2, 0.0, 1.0), clamp(l2, 0.0, 1.0)));
        }
        case OP_COLOR_PASS: {
            let e = enc(c);
            let k = e - u.p0.xyz;
            let d = sqrt(k.x * k.x + k.y * k.y + k.z * k.z);
            let passes = (d <= u.p0.w * 1.2) != (u.i1.x != 0u);
            if passes {
                return c;
            }
            return vec3(luma709(c));
        }
        case OP_GAMMA: {
            let e = enc(c);
            let g = u.p0.x;
            return dec(vec3(powf(max(e.x, 0.0), g), powf(max(e.y, 0.0), g), powf(max(e.z, 0.0), g)));
        }
        case OP_LEVELS: {
            // per channel: input black p0.xyz, input white p1.xyz, output black p2.xyz, output
            // white p3.xyz, gamma (p0.w, p1.w, p2.w)
            let ib = u.p0.xyz; let iw = u.p1.xyz; let ob = u.p2.xyz; let ow = u.p3.xyz;
            let v = clamp((enc(c) - ib) / (iw - ib), vec3(0.0), vec3(1.0));
            return dec(ob + vec3(powf(v.x, u.p0.w), powf(v.y, u.p1.w), powf(v.z, u.p2.w)) * (ow - ob));
        }
        case OP_EXTRACT: {
            let lo = u.p0.x; let hi = u.p0.y; let soft = u.p0.z;
            let l = linear_to_srgb1(max(luma709(c), 0.0));
            let inside = min(clamp((l - lo) / soft, 0.0, 1.0), clamp((hi - l) / soft, 0.0, 1.0));
            return vec3(select(inside, 1.0 - inside, u.i1.x != 0u));
        }
        case OP_INVERT: {
            let ch = u.i1.x;
            let blend = u.p0.x;
            let e = enc(c);
            var o = e;
            if ch == 0u || ch == 1u { o.x = 1.0 - e.x; }
            if ch == 0u || ch == 2u { o.y = 1.0 - e.y; }
            if ch == 0u || ch == 3u { o.z = 1.0 - e.z; }
            return dec(o + (e - o) * blend);
        }
        case OP_POSTERIZE: {
            let n = u.p0.x;
            let e = enc(c) * n;
            return dec(vec3(round_away(e.x), round_away(e.y), round_away(e.z)) / n);
        }
        case OP_ASC_CDL: {
            let e = enc(c);
            let s = u.p0.xyz; let o = u.p1.xyz; let pw = max(u.p2.xyz, vec3(0.0)); let sat = u.p0.w;
            let q = clamp(e * s + o, vec3(0.0), vec3(1.0));
            let v = vec3(powf(q.x, pw.x), powf(q.y, pw.y), powf(q.z, pw.z));
            let l = luma709(v);
            return dec(clamp(l + sat * (v - l), vec3(0.0), vec3(1.0)));
        }
        case OP_CHANNEL_MIX: {
            let v = enc(c);
            let r = u.p0; let g = u.p1; let b = u.p2;
            return dec(clamp(vec3(r.x * v.x + r.y * v.y + r.z * v.z + r.w, g.x * v.x + g.y * v.y + g.z * v.z + g.w, b.x * v.x + b.y * v.y + b.z * v.z + b.w), vec3(0.0), vec3(1.0)));
        }
        case OP_COLOR_REPLACE: {
            let v = enc(c);
            let t = u.p0.xyz; let sim = u.p0.w;
            let dd = v - t;
            let d = sqrt(dd.x * dd.x + dd.y * dd.y + dd.z * dd.z);
            let k = 1.0 - smoothstep_fx(sim * 0.85, max(sim, 1e-4), d);
            if k <= 0.0 {
                return c;
            }
            var repl = u.p1.xyz;
            if u.i1.x == 0u {
                let rh = u.p2.xyz;
                repl = hsl_to_rgb(rh.x, rh.y, rgb_to_hsl(v).z);
            }
            return dec(v + (repl - v) * k);
        }
        default: {
            return c;
        }
    }
}

// ---- colour grade (`effects::LumetriTone::px` / `LumetriGrade::px`, SDR). Parameters in row 0
// of `aux`, curve tables (1024 entries, red channel) in rows 1 … 9; `u.i1.x` = curves present.

const LUMETRI_N: i32 = 1024;

fn tp(i: i32) -> vec4<f32> {
    return textureLoad(aux, vec2(i, 0), 0);
}

fn vdist(p: f32, a: f32, b: f32) -> f32 {
    return powf(powf(abs(a), p) + powf(abs(b), p), 1.0 / p);
}

// ---- LUTs (`assembly_color::Lut::apply`: shaper `Lut1d::apply`, then cube `Lut3d::apply`)

fn lut_texel(k: i32) -> vec3<f32> {
    let w = i32(textureDimensions(lut_tex).x);
    return textureLoad(lut_tex, vec2(k % w, k / w), 0).xyz;
}

fn lut_cube_at(base: i32, n: i32, r: i32, g: i32, b: i32) -> vec3<f32> {
    return lut_texel(base + r + g * n + b * n * n);
}

fn lut_apply(rgb: vec3<f32>) -> vec3<f32> {
    let ns = i32(u.p0.w);
    let nc = i32(u.p1.w);
    var c = rgb;
    if ns > 0 {
        let n = ns - 1;
        let t = clamp((c - u.p0.xyz) / (u.p1.xyz - u.p0.xyz), vec3(0.0), vec3(1.0)) * f32(n);
        var o: vec3<f32>;
        for (var k = 0; k < 3; k++) {
            let i = min(i32(t[k]), max(n - 1, 0));
            let f = t[k] - f32(i);
            let a = lut_texel(i)[k];
            let b = lut_texel(min(i + 1, n))[k];
            o[k] = a + (b - a) * f;
        }
        c = o;
    }
    if nc > 0 {
        let base = ns;
        let n = nc;
        let t = clamp((c - u.p2.xyz) / (u.p3.xyz - u.p2.xyz), vec3(0.0), vec3(1.0)) * f32(n - 1);
        let i = min(vec3<i32>(t), vec3(n - 2));
        let f = t - vec3<f32>(i);
        let fr = f.x; let fg = f.y; let fb = f.z;
        let c000 = lut_cube_at(base, n, i.x, i.y, i.z);
        let c111 = lut_cube_at(base, n, i.x + 1, i.y + 1, i.z + 1);
        var ca: vec3<f32>;
        var cb: vec3<f32>;
        var w: vec4<f32>;
        if fr > fg {
            if fg > fb {
                ca = lut_cube_at(base, n, i.x + 1, i.y, i.z); cb = lut_cube_at(base, n, i.x + 1, i.y + 1, i.z); w = vec4(1.0 - fr, fr - fg, fg - fb, fb);
            } else if fr > fb {
                ca = lut_cube_at(base, n, i.x + 1, i.y, i.z); cb = lut_cube_at(base, n, i.x + 1, i.y, i.z + 1); w = vec4(1.0 - fr, fr - fb, fb - fg, fg);
            } else {
                ca = lut_cube_at(base, n, i.x, i.y, i.z + 1); cb = lut_cube_at(base, n, i.x + 1, i.y, i.z + 1); w = vec4(1.0 - fb, fb - fr, fr - fg, fg);
            }
        } else if fb > fg {
            ca = lut_cube_at(base, n, i.x, i.y, i.z + 1); cb = lut_cube_at(base, n, i.x, i.y + 1, i.z + 1); w = vec4(1.0 - fb, fb - fg, fg - fr, fr);
        } else if fb > fr {
            ca = lut_cube_at(base, n, i.x, i.y + 1, i.z); cb = lut_cube_at(base, n, i.x, i.y + 1, i.z + 1); w = vec4(1.0 - fg, fg - fb, fb - fr, fr);
        } else {
            ca = lut_cube_at(base, n, i.x, i.y + 1, i.z); cb = lut_cube_at(base, n, i.x + 1, i.y + 1, i.z); w = vec4(1.0 - fg, fg - fr, fr - fb, fb);
        }
        c = w.x * c000 + w.y * ca + w.z * cb + w.w * c111;
    }
    return c;
}

fn lumetri_tone(c: vec3<f32>, px: vec2<i32>) -> vec3<f32> {
    let t0 = tp(0); let t1 = tp(1); let t2 = tp(2); let t3 = tp(3); let t4 = tp(4); let t5 = tp(5); let t6 = tp(6);
    let sh = t1.z; let hl = t1.w;
    let contrast = t2.x; let faded = t2.y; let tbal = t2.z; let sat = t2.w;
    let vib = t3.w; let va = t4.w;
    // white balance + exposure in linear light
    var v = enc(c * t0.xyz * t0.w);
    // whites / blacks: endpoints
    let b0 = t1.x; let w0 = t1.y;
    v = (v - b0) / max(w0 - b0, 1e-3);
    // highlights / shadows
    let l = luma709(v);
    let a = clamp(1.0 - l, 0.0, 1.0);
    let ws = a * a * a;
    let bq = clamp(l, 0.0, 1.0);
    let whl = bq * bq * bq;
    let nl = max(l + sh * 0.35 * ws + hl * 0.35 * whl, 0.0);
    if l > 1e-5 {
        v = v * (nl / l);
    }
    if abs(contrast) > 1e-4 {
        let k = 1.0 + contrast;
        let q = clamp(v, vec3(0.0), vec3(1.0));
        let s = q * q * (3.0 - 2.0 * q);
        if k >= 1.0 {
            v = q + (s - q) * (k - 1.0);
        } else {
            v = 0.5 + (q - 0.5) * k;
        }
    }
    if faded > 0.0 {
        v = v * (1.0 - 0.25 * faded) + 0.12 * faded;
    }
    // split tone
    if t6.w != 0.0 {
        let l2 = clamp(luma709(v) + 0.5 * tbal, 0.0, 1.0);
        v += (t3.xyz - 0.5) * 0.3 * (1.0 - l2) + (t4.xyz - 0.5) * 0.3 * l2;
    }
    // saturation & vibrance
    let l3 = luma709(v);
    let cur = max(max(v.x, v.y), v.z) - min(min(v.x, v.y), v.z);
    let s = sat * (1.0 + vib * (1.0 - clamp(cur, 0.0, 1.0)));
    v = l3 + (v - l3) * s;
    // vignette
    if abs(va) > 1e-4 {
        let vmid = t5.x; let vfeather = t5.y; let vsx = t5.z; let vp = t5.w;
        let nx = (f32(px.x) / t6.y - 0.5) * 2.0 * vsx;
        let ny = (f32(px.y) / t6.z - 0.5) * 2.0;
        let d = vdist(vp, nx, ny) / t6.x;
        let edge = clamp((d - vmid * 0.9) / (max(vfeather, 0.01) * 0.9), 0.0, 1.0);
        let e2 = edge * edge * (3.0 - 2.0 * edge);
        let k = 1.0 + va * 0.2 * e2;
        if va < 0.0 {
            v = v * max(k, 0.0);
        } else {
            v = v + (1.0 - v) * (k - 1.0);
        }
    }
    return dec(v);
}

fn has_curve(k: u32) -> bool {
    return ((u.i1.x >> k) & 1u) != 0u;
}

fn curve(k: i32, x: f32) -> f32 {
    let p = clamp(x, 0.0, 1.0) * f32(LUMETRI_N - 1);
    let i = i32(p);
    let j = min(i + 1, LUMETRI_N - 1);
    let a = textureLoad(aux, vec2(i, 1 + k), 0).r;
    let b = textureLoad(aux, vec2(j, 1 + k), 0).r;
    return a + (b - a) * (p - f32(i));
}

fn s_curve(v: vec3<f32>, k: f32) -> vec3<f32> {
    let x = clamp(v, vec3(0.0), vec3(1.0));
    return x + (x * x * (3.0 - 2.0 * x) - x) * k;
}

// `effects::apply_look`
fn apply_look(look: u32, c: vec3<f32>) -> vec3<f32> {
    let l = luma709(c);
    let g = vec3(l);
    switch look {
        case 1u: {
            return s_curve(c + vec3(0.0, 0.08, 0.1) * (1.0 - l) + vec3(0.1, 0.04, -0.06) * l, 0.35);
        }
        case 2u: {
            let c2 = vec3(c.x * 1.06 + 0.02, c.y * 1.0 + 0.01, c.z * 0.9);
            return (c2 + (g - c2) * 0.15) * 0.94 + 0.04;
        }
        case 3u: {
            return s_curve(vec3(c.x * 0.9, c.y * 0.98, c.z * 1.1 + 0.02), 0.2);
        }
        case 4u: {
            return s_curve(c + (g - c) * 0.55, 0.6);
        }
        case 5u: {
            return 0.08 + (c + (g - c) * 0.25) * 0.84;
        }
        case 6u: {
            return s_curve(g, 0.3);
        }
        case 7u: {
            return s_curve(vec3(c.x * 1.1 + 0.03, c.y * 1.02 + 0.01, c.z * 0.82), 0.15);
        }
        case 8u: {
            return vec3(c.x * 0.75, c.y * 0.85, c.z * 1.15) * 0.8;
        }
        default: {
            return c;
        }
    }
}

fn lumetri_grade(c: vec3<f32>) -> vec3<f32> {
    let g0 = tp(0); let g1 = tp(1); let g2 = tp(2); let g3 = tp(3);
    var v = enc(c);
    let look = u32(g0.x);
    if u.i1.y != 0u {
        let lk = lut_apply(clamp(v, vec3(0.0), vec3(1.0)));
        v = v + (lk - v) * g0.y;
    } else if look > 0u {
        let lk = apply_look(look, v);
        v = v + (lk - v) * g0.y;
    }
    if g0.z != 0.0 {
        let l = clamp(luma709(v), 0.0, 1.0);
        let wsh = (1.0 - l) * (1.0 - l);
        let whi = l * l;
        let wmid = max(1.0 - wsh - whi, 0.0);
        // lift (shadows), gamma-ish (midtones), gain (highlights)
        v += (g1.xyz * 0.3 + g0.w * 0.3) * wsh;
        v += (g2.xyz * 0.3 + g1.w * 0.3) * wmid;
        v *= 1.0 + (g3.xyz * 0.5 + g2.w * 0.5) * whi;
    }
    if has_curve(0u) {
        v = vec3(curve(0, v.x), curve(0, v.y), curve(0, v.z));
    }
    if has_curve(1u) {
        v.x = curve(1, v.x);
    }
    if has_curve(2u) {
        v.y = curve(2, v.y);
    }
    if has_curve(3u) {
        v.z = curve(3, v.z);
    }
    if (u.i1.x & 0x1f0u) != 0u {
        let h0 = rgb_to_hsl(clamp(v, vec3(0.0), vec3(1.0)));
        var h = h0;
        if has_curve(5u) {
            h.x = fract_euclid(h.x + (curve(5, h0.x) - 0.5));
        }
        var sm = 1.0;
        if has_curve(4u) {
            sm *= curve(4, h0.x) * 2.0;
        }
        if has_curve(7u) {
            sm *= curve(7, h0.z) * 2.0;
        }
        if has_curve(8u) {
            sm *= curve(8, h0.y) * 2.0;
        }
        h.y = clamp(h.y * sm, 0.0, 1.0);
        if has_curve(6u) {
            h.z = clamp(h.z + (curve(6, h0.x) - 0.5) * 0.5, 0.0, 1.0);
        }
        v = hsl_to_rgb(h.x, h.y, h.z);
    }
    return dec(v);
}

// `effects::LumetriHsl::px_direct` (SDR): parameters in row 0 of `aux` (`fx::steps`).
fn hsl_band(x: f32, lo: f32, hi: f32, soft: f32) -> f32 {
    var a = 1.0;
    if lo > 0.0 {
        a = clamp((x - lo) / soft, 0.0, 1.0);
    }
    var b = 1.0;
    if hi < 1.0 {
        b = clamp((hi - x) / soft, 0.0, 1.0);
    }
    return min(a, b);
}

// `HslKey::key` of the grading signal (before Refine and Invert).
fn hsl_key(c: vec3<f32>) -> f32 {
    let k0 = tp(0); let k1 = tp(1); let k2 = tp(2);
    let uu = clamp(enc(c), vec3(0.0), vec3(1.0));
    let h = rgb_to_hsl(uu);
    let d0 = abs(h.x - k0.x);
    let dh = min(d0, 1.0 - d0);
    var mh = 1.0;
    if k2.y != 0.0 {
        mh = 1.0 - clamp((dh - k0.y / 2.0) / k1.z, 0.0, 1.0);
    }
    var ms = 1.0;
    if k2.z != 0.0 {
        ms = hsl_band(h.y, k0.z, k0.w, k1.w);
    }
    var ml = 1.0;
    if k2.w != 0.0 {
        ml = hsl_band(h.z, k1.x, k1.y, k2.x);
    }
    return mh * ms * ml;
}

fn lumetri_hsl(c: vec3<f32>) -> vec3<f32> {
    var m = hsl_key(c);
    if tp(3).x != 0.0 {
        m = 1.0 - m;
    }
    return hsl_apply(c, m);
}

// `LumetriHsl::px`: the correction (or mask view) of `c` with key `m` (after Invert).
fn hsl_apply(c: vec3<f32>, m: f32) -> vec3<f32> {
    let k3 = tp(3); let k4 = tp(4); let k5 = tp(5);
    let uu = clamp(enc(c), vec3(0.0), vec3(1.0));
    let h = rgb_to_hsl(uu);
    let mode = u32(k3.z);
    if mode == 1u {
        let g = h.z;
        return dec(g + (uu - g) * m);
    }
    if mode == 2u {
        return dec(uu * m);
    }
    if mode == 3u {
        return dec(vec3(m));
    }
    let contrast = k3.y; let htemp = k3.w;
    let htint = k4.x; let hsat = k4.y; let hshift = k4.z; let hlight = k4.w;
    var hh = h;
    hh.x = fract_euclid(hh.x + hshift);
    hh.y = clamp(hh.y * hsat, 0.0, 1.0);
    var c2 = hsl_to_rgb(hh.x, hh.y, hh.z);
    c2.x *= 1.0 + 0.25 * htemp;
    c2.z *= 1.0 - 0.25 * htemp;
    c2.y *= 1.0 - 0.2 * htint;
    if k5.w != 0.0 {
        // 3-wheel Correction: shadows (row 6) / midtones (row 5) / highlights (row 7)
        let k6 = tp(6); let k7 = tp(7);
        let l = 0.2126 * uu.x + 0.7152 * uu.y + 0.0722 * uu.z;
        let ws = (1.0 - l) * (1.0 - l); let wh = l * l;
        let wm = max(1.0 - ws - wh, 0.0);
        c2 += ((k6.xyz + k6.w) * ws + (k5.xyz + hlight) * wm + (k7.xyz + k7.w) * wh) * 0.3;
    } else {
        c2 += (k5.xyz + hlight) * 0.3;
    }
    if abs(contrast) > 1e-4 {
        c2 = 0.5 + (c2 - 0.5) * (1.0 + contrast);
    }
    // float SDR: outside the key the picture keeps its super-whites
    var base = uu;
    if u.i0.w != 0u {
        base = enc(c);
    }
    return dec(base + (c2 - uu) * m);
}

// ---- Chroma Key (`vfx::UltraKey::apply`)

// `assembly_color::rgb_to_ycbcr` with the BT.709 matrix.
fn ycbcr709(c: vec3<f32>) -> vec3<f32> {
    let kr = 0.2126;
    let kb = 0.0722;
    let kg = 1.0 - kr - kb;
    let y = kr * c.x + kg * c.y + kb * c.z;
    return vec3(y, (c.z - y) / (2.0 * (1.0 - kb)), (c.x - y) / (2.0 * (1.0 - kr)));
}

// `effects::dec`: always clipped (Chroma Key clips whatever the sequence's float SDR setting).
fn dec_clipped(c: vec3<f32>) -> vec3<f32> {
    let m = clamp(c, vec3(0.0), vec3(1.0));
    return vec3(srgb_to_linear1(m.x), srgb_to_linear1(m.y), srgb_to_linear1(m.z));
}

// The matte (key plane): `UltraKey::apply`'s matte stage. p0 = key Y′CbCr + |chroma|², p1 =
// gain, highlight, shadow, tolerance, p2.x = pedestal.
fn ultra_matte(o: vec4<f32>) -> f32 {
    if o.a <= 1e-6 {
        return 0.0;
    }
    let y = ycbcr709(enc(o.rgb / o.a));
    let k = u.p0.xyz;
    let kmag2 = u.p0.w;
    let proj = (y.y * k.y + y.z * k.z) / kmag2;
    let d1 = y.y - proj * k.y;
    let d2 = y.z - proj * k.z;
    let perp = sqrt(d1 * d1 + d2 * d2) / sqrt(kmag2);
    let keyness = clamp(proj, 0.0, 1.5) * (1.0 - smoothstep_fx(0.0, u.p1.w, perp));
    var m = clamp(1.0 - keyness * u.p1.x, 0.0, 1.0);
    m += max(y.x - k.x, 0.0) * u.p1.y * 2.0 * min(keyness, 1.0);
    m += max(k.x - y.x, 0.0) * u.p1.z * 2.0 * min(keyness, 1.0);
    let ped = u.p2.x;
    return clamp((clamp(m, 0.0, 1.0) - ped) / (1.0 - ped), 0.0, 1.0);
}

// One axis of `ultra_matte_filter`'s integer pass: the minimum (erode) or mean over 2r+1 samples
// of channel `ch`, clamped to the edge.
fn ultra_filter_1d(p: vec2<i32>, r: i32, erode: bool, vertical: bool, ch: i32) -> f32 {
    let s = size();
    let n = select(s.x, s.y, vertical);
    let x = select(p.x, p.y, vertical);
    var v = select(0.0, 1.0, erode);
    for (var off = 0; off <= 2 * r; off++) {
        let j = min(max(x + off - r, 0), n - 1);
        let sample = ld(select(vec2(j, p.y), vec2(p.x, j), vertical))[ch];
        if erode {
            v = min(v, sample);
        } else {
            v += sample;
        }
    }
    if erode {
        return v;
    }
    return v / f32(2 * r + 1);
}

// The spill / colour pass on the kept image `o` with matte `a` (`lut_tex`). p0 = contrast, mid
// point, spill, desaturate; p1 = range, spill luma, cc saturation, cc hue; p2.x = cc luminance;
// i1 = output, dominant channel, colour correction on.
fn ultra_apply(o: vec4<f32>, a0: f32) -> vec4<f32> {
    var a = a0;
    let contrast = u.p0.x;
    let mid = u.p0.y;
    if contrast > 0.0 {
        a = clamp((a - mid) * (1.0 + contrast * 4.0) + mid, 0.0, 1.0);
    }
    let src_a = o.a;
    var v = enc(select(vec3(0.0), o.rgb / o.a, o.a > 1e-6));
    let dom = i32(min(u.i1.y, 2u));
    let o1 = v[(dom + 1) % 3];
    let o2 = v[(dom + 2) % 3];
    let range = u.p1.x;
    let limit = max(o1, o2) * (1.0 - range) + (o1 + o2) * 0.5 * range;
    let excess = max(v[dom] - limit, 0.0);
    let spill = u.p0.z;
    if excess > 0.0 && spill > 0.0 {
        let l0 = luma709(v);
        v[dom] -= excess * spill;
        let l1 = luma709(v);
        v += vec3((l0 - l1) * u.p1.y);
    }
    let lm = luma709(v);
    let amount = u.p0.w * (1.0 - a) * min(excess * 4.0, 1.0);
    v = lm + (v - lm) * (1.0 - amount);
    if u.i1.z != 0u {
        var h = rgb_to_hsl(clamp(v, vec3(0.0), vec3(1.0)));
        h.x = fract_euclid(h.x + u.p1.w);
        h.y = clamp(h.y * u.p1.z, 0.0, 1.0);
        h.z = clamp(h.z * u.p2.x, 0.0, 1.0);
        v = hsl_to_rgb(h.x, h.y, h.z);
    }
    let l = dec_clipped(v);
    switch u.i1.x {
        case 1u: {
            return vec4(vec3(srgb_to_linear1(a) * src_a), src_a);
        }
        case 2u: {
            return vec4(l * src_a, src_a);
        }
        default: {
            let na = a * src_a;
            return vec4(l * na, na);
        }
    }
}

// One output pixel of every op but the running-sum box blur.
fn pixel(op: u32, p: vec2<i32>) -> vec4<f32> {
    let s = size();
    let pc = vec2<f32>(p) + 0.5;
    switch op {
        case OP_INVERT_ALPHA: {
            let o = ld(p);
            let a = o.a;
            let na = 1.0 - a;
            let k = select(0.0, na / a, a > 1e-6);
            let blend = u.p0.x;
            return vec4(o.rgb * k, na * (1.0 - blend) + a * blend);
        }
        case OP_ALPHA_ADJUST: {
            let o = ld(p);
            let c = select(o.rgb / o.a, vec3(0.0), o.a <= 1e-6);
            var a = select(o.a, 1.0, u.i1.x != 0u);
            if u.i1.y != 0u {
                a = 1.0 - a;
            }
            a = clamp(a * u.p0.x, 0.0, 1.0);
            if u.i1.z != 0u {
                return vec4(vec3(srgb_to_linear1(a)), 1.0);
            }
            return vec4(c * a, a);
        }
        case OP_BOX: {
            // one box pass along x (i1.z = 0) or y (1): mean over 2r+1 pixels, clamped to the
            // edge (repeat) or skipping pixels outside, as `effects::box_rows`
            let r = i32(u.i1.x);
            let repeat = u.i1.y != 0u;
            let vertical = u.i1.z != 0u;
            let n = select(s.x, s.y, vertical);
            let x = select(p.x, p.y, vertical);
            var acc = vec4(0.0);
            for (var i = x - r; i <= x + r; i++) {
                if repeat || (i >= 0 && i < n) {
                    let j = clamp(i, 0, n - 1);
                    acc += ld(select(vec2(j, p.y), vec2(p.x, j), vertical));
                }
            }
            return acc * (1.0 / f32(2 * r + 1));
        }
        case OP_DIRECTIONAL: {
            let steps = u.i1.x;
            let dx = u.p0.x; let dy = u.p0.y;
            var acc = vec4(0.0);
            for (var i = 0u; i < steps; i++) {
                let t = f32(i) / f32(steps - 1u) - 0.5;
                acc += sample_clamped(pc.x + dx * t, pc.y + dy * t);
            }
            return acc / f32(steps);
        }
        case OP_HSL_KEY: {
            let o = ld(p);
            if o.a <= 1e-6 {
                return vec4(0.0);
            }
            return vec4(hsl_key(o.rgb / o.a));
        }
        case OP_MEDIAN: {
            // `effects::median_filter` (window clipped at the edges, upper median) mixed in
            // by Denoise; radius ≤ `GPU_HSL_MEDIAN_MAX`
            let r = i32(u.i1.x);
            var win: array<f32, 49>;
            var n = 0;
            for (var yy = max(p.y - r, 0); yy <= min(p.y + r, s.y - 1); yy++) {
                for (var xx = max(p.x - r, 0); xx <= min(p.x + r, s.x - 1); xx++) {
                    if n < 49 {
                        win[n] = ld(vec2(xx, yy)).x;
                        n++;
                    }
                }
            }
            for (var i = 1; i < n; i++) {
                let v = win[i];
                var j = i - 1;
                while j >= 0 && win[j] > v {
                    win[j + 1] = win[j];
                    j--;
                }
                win[j + 1] = v;
            }
            let m = ld(p).x;
            return vec4(m + (win[n / 2] - m) * u.p0.x);
        }
        case OP_UNSHARP: {
            // src: the blurred image, aux: the original
            let o0 = textureLoad(aux, p, 0);
            var o = o0;
            let bq = ld(p);
            let amount = u.p0.x; let th = u.p0.y;
            for (var k = 0; k < 3; k++) {
                let d = o[k] - bq[k];
                if abs(d) >= th * o.a {
                    o[k] = max(o[k] + d * amount, 0.0);
                }
            }
            if u.i1.x != 0u {
                // HSL Correction ▸ Sharpen: mixed in through the key (i1.y: Invert)
                var m = textureLoad(lut_tex, p, 0).x;
                if u.i1.y != 0u {
                    m = 1.0 - m;
                }
                return vec4(o0.rgb + (o.rgb - o0.rgb) * m, o0.a);
            }
            return o;
        }
        case OP_CROP: {
            let x0 = u.p0.x; let x1 = u.p0.y; let y0 = u.p0.z; let y1 = u.p0.w; let fe = u.p1.x;
            let d = min(min(pc.x - x0, x1 - pc.x), min(pc.y - y0, y1 - pc.y));
            var a: f32;
            if fe > 0.0 {
                a = clamp(d / fe, 0.0, 1.0);
            } else {
                a = clamp(d + 0.5, 0.0, 1.0);
            }
            let o = ld(p);
            return select(o, o * a, a < 1.0);
        }
        case OP_RESAMPLE: {
            // inverse map p0 = (a b c d), p1 = (e f opacity valid); rect i1 = x0 x1 y0 y1
            if u.p1.w == 0.0 || u32(p.x) < u.i1.x || u32(p.x) >= u.i1.y || u32(p.y) < u.i1.z || u32(p.y) >= u.i1.w {
                return vec4(0.0);
            }
            let m0 = u.p0; let m1 = u.p1;
            let uu = m0.x * pc.x + m0.z * pc.y + m1.x;
            let vv = m0.y * pc.x + m0.w * pc.y + m1.y;
            if uu < -1.0 || vv < -1.0 || uu > f32(s.x) + 1.0 || vv > f32(s.y) + 1.0 {
                return vec4(0.0);
            }
            return sample_bilinear(uu, vv) * m1.z;
        }
        case OP_HFLIP: {
            return ld(vec2(s.x - 1 - p.x, p.y));
        }
        case OP_VFLIP: {
            return ld(vec2(p.x, s.y - 1 - p.y));
        }
        case OP_MIRROR: {
            let c = u.p0.xy; let nrm = u.p0.zw;
            let d = (pc.x - c.x) * nrm.x + (pc.y - c.y) * nrm.y;
            if d > 0.0 {
                return sample_bilinear(pc.x - 2.0 * d * nrm.x, pc.y - 2.0 * d * nrm.y);
            }
            return ld(p);
        }
        case OP_OFFSET: {
            let w = f32(s.x); let h = f32(s.y);
            // dx, dy in 0..w / 0..h, so the shifted coordinate is within (-w, w + 0.5)
            var uu = pc.x - u.p0.x;
            var vv = pc.y - u.p0.y;
            if uu < 0.0 { uu += w; }
            if uu >= w { uu -= w; }
            if vv < 0.0 { vv += h; }
            if vv >= h { vv -= h; }
            let q = sample_clamped(uu, vv);
            let o = ld(p);
            return q + (o - q) * u.p0.z;
        }
        case OP_MASK: {
            // masks (`lut_tex`: `fx::mask_table`): a masked effect mixes the image before it
            // (aux) with its result (src), `mask::mix`; opacity masks (i1.x = 1) scale the
            // premultiplied pixels, `mask::scale_by`
            let c = mask_coverage(pc);
            let e = ld(p);
            if u.i1.x != 0u {
                return e * c;
            }
            let o = textureLoad(aux, p, 0);
            return o + (e - o) * c;
        }
        case OP_ULTRA_MATTE: {
            return vec4(ultra_matte(ld(p)));
        }
        case OP_ULTRA_FILTER: {
            // horizontal (i1.z = 0): the floor radius in red, the ceiling one in green (when the
            // radius has a fraction p0.x); vertical: each of those again, mixed by the fraction
            let r = i32(u.i1.x);
            let erode = u.i1.y != 0u;
            let vertical = u.i1.z != 0u;
            let fr = u.p0.x;
            let lo = ultra_filter_1d(p, r, erode, vertical, 0);
            var hi = lo;
            if fr > 0.0 {
                hi = ultra_filter_1d(p, r + 1, erode, vertical, select(0, 1, vertical));
            }
            if vertical {
                return vec4(select(lo, lo + (hi - lo) * fr, fr > 0.0));
            }
            return vec4(lo, hi, 0.0, 0.0);
        }
        case OP_ULTRA_APPLY: {
            return ultra_apply(ld(p), textureLoad(lut_tex, p, 0).x);
        }
        case OP_REGION: {
            // an adjustment layer's Motion region (`FxOp::Region`): the pixels scaled by the
            // bilinear coverage of an opaque p2.x × p2.y image through the inverse map p0 / p1.xy
            // (`Image::transformed`, `gpufx::region_resample`); rect i1 = x0 x1 y0 y1
            if u.p1.w == 0.0 || u32(p.x) < u.i1.x || u32(p.x) >= u.i1.y || u32(p.y) < u.i1.z || u32(p.y) >= u.i1.w {
                return vec4(0.0);
            }
            let m0 = u.p0; let m1 = u.p1; let rs = u.p2.xy;
            let uu = m0.x * pc.x + m0.z * pc.y + m1.x;
            let vv = m0.y * pc.x + m0.w * pc.y + m1.y;
            if uu < -1.0 || vv < -1.0 || uu > rs.x + 1.0 || vv > rs.y + 1.0 {
                return vec4(0.0);
            }
            let cx = clamp(min(uu + 0.5, rs.x + 0.5 - uu), 0.0, 1.0);
            let cy = clamp(min(vv + 0.5, rs.y + 0.5 - vv), 0.0, 1.0);
            return ld(p) * (cx * cy);
        }
        case OP_LUMETRI_TONE, OP_LUMETRI_GRADE, OP_LUMETRI_HSL: {
            let o = ld(p);
            let a = o.a;
            if a <= 1e-6 {
                return o;
            }
            if op == OP_LUMETRI_TONE {
                var c = o.rgb / a;
                if u.i1.y != 0u {
                    c = dec(lut_apply(clamp(enc(c), vec3(0.0), vec3(1.0))));
                }
                return vec4(lumetri_tone(c, p) * a, a);
            }
            if op == OP_LUMETRI_HSL {
                if u.i1.x != 0u {
                    // the refined key plane
                    var m = textureLoad(lut_tex, p, 0).x;
                    if tp(3).x != 0.0 {
                        m = 1.0 - m;
                    }
                    return vec4(hsl_apply(o.rgb / a, m) * a, a);
                }
                return vec4(lumetri_hsl(o.rgb / a) * a, a);
            }
            return vec4(lumetri_grade(o.rgb / a) * a, a);
        }
        default: {
            let o = ld(p);
            let a = o.a;
            // ProcAmp Split Screen: the right part stays unadjusted
            if a <= 1e-6 || (op == OP_PROC_AMP && pc.x >= u.p1.x) {
                return o;
            }
            return vec4(color_op(op, o.rgb / a) * a, a);
        }
    }
}

@compute @workgroup_size(16, 16)
fn fx_px(@builtin(global_invocation_id) id: vec3<u32>) {
    if id.x >= u.i0.y || id.y >= u.i0.z {
        return;
    }
    let p = vec2<i32>(id.xy);
    textureStore(dst, p, pixel(u.i0.x, p));
}

// A box pass as a running sum along one row (i1.z = 0) or column (1) per invocation: O(1) per
// pixel for any radius, the arithmetic of `effects::box_rows`.
@compute @workgroup_size(64)
fn fx_run(@builtin(global_invocation_id) id: vec3<u32>) {
    let s = size();
    let vertical = u.i1.z != 0u;
    let n = select(s.x, s.y, vertical);
    let lines = select(s.y, s.x, vertical);
    let line = i32(id.x);
    if line >= lines {
        return;
    }
    let r = i32(u.i1.x);
    let repeat = u.i1.y != 0u;
    let inv = 1.0 / f32(2 * r + 1);
    var acc = vec4(0.0);
    for (var i = -r; i <= r; i++) {
        if repeat || (i >= 0 && i < n) {
            let j = clamp(i, 0, n - 1);
            acc += ld(select(vec2(j, line), vec2(line, j), vertical));
        }
    }
    for (var x = 0; x < n; x++) {
        textureStore(dst, select(vec2(x, line), vec2(line, x), vertical), acc * inv);
        let out_i = x - r;
        let in_i = x + r + 1;
        if repeat || out_i >= 0 {
            let j = clamp(out_i, 0, n - 1);
            acc -= ld(select(vec2(j, line), vec2(line, j), vertical));
        }
        if repeat || in_i < n {
            let j = clamp(in_i, 0, n - 1);
            acc += ld(select(vec2(j, line), vec2(line, j), vertical));
        }
    }
}

// Mask coverage at a pixel centre: `assembly_render::mask::coverage_at` (the CPU's row algorithm
// gives the same values) over the table `fx::mask_table` writes into `lut_tex`.
fn mask_texel(i: u32) -> vec4<f32> {
    return textureLoad(lut_tex, vec2<i32>(i32(i % 1024u), i32(i / 1024u)), 0);
}

fn mask_falloff(s: f32, feather: f32) -> f32 {
    let w = max(feather, 1.0);
    let t = clamp(s / w + 0.5, 0.0, 1.0);
    let smooth_t = t * t * (3.0 - 2.0 * t);
    return t + (smooth_t - t) * min(feather, 1.0);
}

// MaskMode index: None 0, Add 1, Subtract 2, Intersect 3, Lighten 4, Darken 5, Difference 6.
fn mask_combine(mode: u32, a: f32, m: f32) -> f32 {
    switch mode {
        case 1u: { return a + m - a * m; }
        case 2u: { return a * (1.0 - m); }
        case 3u: { return a * m; }
        case 4u: { return max(a, m); }
        case 5u: { return min(a, m); }
        case 6u: { return a + m - 2.0 * a * m; }
        default: { return a; }
    }
}

fn mask_coverage(p: vec2<f32>) -> f32 {
    let n = u32(mask_texel(0u).x);
    let first = u32(mask_texel(1u).z);
    var acc = select(0.0, 1.0, first == 2u || first == 3u || first == 5u);
    for (var i = 0u; i < n; i++) {
        let head = mask_texel(1u + 3u * i);
        let k = mask_texel(2u + 3u * i);
        let bb = mask_texel(3u + 3u * i);
        let start = u32(head.x);
        let len = u32(head.y);
        let band = k.w;
        var sd = -band;
        // farther than the band from the bounding box: outside, every edge beyond the band
        if len >= 3u && p.x >= bb.x - band && p.x <= bb.z + band && p.y >= bb.y - band && p.y <= bb.w + band {
            var wind = 0;
            var d2 = band * band;
            var a = mask_texel(start + len - 1u).xy;
            for (var j = 0u; j < len; j++) {
                let c = mask_texel(start + j).xy;
                if (a.y <= p.y) != (c.y <= p.y) {
                    let t = (p.y - a.y) / (c.y - a.y);
                    if a.x + (c.x - a.x) * t < p.x {
                        wind += select(-1, 1, c.y > a.y);
                    }
                }
                let d = c - a;
                let q = p - a;
                let l2 = dot(d, d);
                var tt = 0.0;
                if l2 > 0.0 {
                    tt = clamp(dot(q, d) / l2, 0.0, 1.0);
                }
                let e = q - d * tt;
                d2 = min(d2, dot(e, e));
                a = c;
            }
            let d = sqrt(d2);
            sd = select(-d, d, wind != 0);
        }
        let c = mask_falloff(sd + k.y, k.x);
        let v = k.z * select(c, 1.0 - c, head.w != 0.0);
        acc = clamp(mask_combine(u32(head.z), acc, v), 0.0, 1.0);
    }
    return acc;
}

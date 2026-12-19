// Two-input transition mix (TRN-044): the outgoing (A) and incoming (B) canvases, both linear
// premultiplied RGBA at the output size, mixed per pixel with the CPU reference's maths
// (`assembly_render::transitions`, numbers from `transitions::gpu_mix`).

struct Mix {
    // kind, sample count, width, height
    head: vec4<f32>,
    v: array<vec4<f32>, 4>,
    // per motion-blur sample: A offset (xy), B offset (zw)
    s: array<vec4<f32>, 12>,
};

@group(0) @binding(0) var<uniform> u: Mix;
@group(0) @binding(1) var ta: texture_2d<f32>;
@group(0) @binding(2) var tb: texture_2d<f32>;

@vertex
fn vs(@builtin(vertex_index) vi: u32) -> @builtin(position) vec4<f32> {
    let x = f32((vi << 1u) & 2u) * 2.0 - 1.0;
    let y = f32(vi & 2u) * 2.0 - 1.0;
    return vec4(x, y, 0.0, 1.0);
}

fn load(t: texture_2d<f32>, x: i32, y: i32) -> vec4<f32> {
    let d = vec2<i32>(textureDimensions(t));
    return textureLoad(t, clamp(vec2(x, y), vec2(0), d - vec2(1)), 0);
}

// `Image::sample_bilinear_clamped`
fn bilinear(t: texture_2d<f32>, x: f32, y: f32) -> vec4<f32> {
    let d = vec2<f32>(textureDimensions(t));
    let fx = clamp(x - 0.5, 0.0, d.x - 1.0);
    let fy = clamp(y - 0.5, 0.0, d.y - 1.0);
    let x0 = floor(fx);
    let y0 = floor(fy);
    let i = i32(x0);
    let j = i32(y0);
    let top = mix(load(t, i, j), load(t, i + 1, j), fx - x0);
    let bot = mix(load(t, i, j + 1), load(t, i + 1, j + 1), fx - x0);
    return mix(top, bot, fy - y0);
}

// `transitions::smoothstep` (a step when the edges meet)
fn sstep(e0: f32, e1: f32, x: f32) -> f32 {
    if e1 <= e0 {
        return select(1.0, 0.0, x < e0);
    }
    let t = clamp((x - e0) / (e1 - e0), 0.0, 1.0);
    return t * t * (3.0 - 2.0 * t);
}

// `transitions::hash`
fn hash(x: i32, y: i32, s: u32) -> f32 {
    var h = bitcast<u32>(x) * 0x8DA6B343u ^ bitcast<u32>(y) * 0xD8163841u ^ s * 0xCB1AB31Fu ^ 0x9E3779B9u;
    h ^= h >> 15u;
    h = h * 0x2C1B3C6Du;
    h ^= h >> 12u;
    h = h * 0x297A2D39u;
    h ^= h >> 15u;
    return f32(h >> 8u) / 16777216.0;
}

// `transitions::vnoise`
fn vnoise(x: f32, y: f32, s: u32) -> f32 {
    let xi = floor(x);
    let yi = floor(y);
    let fx = x - xi;
    let fy = y - yi;
    let ux = fx * fx * (3.0 - 2.0 * fx);
    let uy = fy * fy * (3.0 - 2.0 * fy);
    let i = i32(xi);
    let j = i32(yi);
    let top = mix(hash(i, j, s), hash(i + 1, j, s), ux);
    let bot = mix(hash(i, j + 1, s), hash(i + 1, j + 1, s), ux);
    return top + (bot - top) * uy;
}

// `transitions::fbm`
fn fbm(x: f32, y: f32, s: u32) -> f32 {
    var v = 0.0;
    var amp = 0.5;
    var f = 1.0;
    var norm = 0.0;
    for (var o = 0u; o < 4u; o++) {
        v += vnoise(x * f, y * f, s + o * 101u) * amp;
        norm += amp;
        amp *= 0.5;
        f *= 2.03;
    }
    return v / norm;
}

// `transitions::luma`
fn luma(c: vec4<f32>) -> f32 {
    return 0.2126 * c.r + 0.7152 * c.g + 0.0722 * c.b;
}

const PI: f32 = 3.14159265358979;
const TAU: f32 = 6.28318530717959;
const HALF_PI: f32 = 1.57079632679490;

// `wipe::star_dist`
fn star_dist(x: f32, y: f32, n: f32, inner: f32) -> f32 {
    let r = sqrt(x * x + y * y);
    if r < 1e-6 {
        return 0.0;
    }
    let th = atan2(-y, x) - HALF_PI;
    let seg = TAU / max(n, 2.0);
    let a = seg / 2.0 - abs(th - seg * floor(th / seg) - seg / 2.0);
    let ri = clamp(inner, 0.05, 1.0);
    let ex = ri * cos(seg / 2.0) - 1.0;
    let ey = ri * sin(seg / 2.0);
    let denom = cos(a) * ey - sin(a) * ex;
    let tr = select(ey / denom, 1.0, abs(denom) < 1e-9);
    return r / max(tr, 0.05);
}

// `wipe::Field::at`
fn field(x: f32, y: f32) -> f32 {
    let k = u32(u.v[0].x);
    let c = u.v[0].yz;
    let asp = u.v[0].w;
    let ax = abs(x - c.x);
    let ay = abs(y - c.y) * asp;
    switch k {
        case 0u: { return x * u.v[1].x + y * u.v[1].y; }
        case 1u: { return sqrt((x - c.x) * (x - c.x) + (y - c.y) * (y - c.y)); }
        case 2u: { return max(ax, ay); }
        case 3u: { return ax + ay; }
        case 4u: { return min(max(ax / 0.3, ay), max(ax, ay / 0.3)); }
        case 5u: { return ax; }
        case 7u: {
            let t = atan2(x - c.x, -(y - c.y)) - u.v[1].x;
            return (t - TAU * floor(t / TAU)) / TAU * u.v[1].y;
        }
        case 8u: {
            let t0 = atan2(y - c.y, x - c.x) - u.v[1].x;
            var t = t0 - TAU * floor(t0 / TAU);
            t = select(min(t, HALF_PI), 0.0, t > PI * 1.5);
            return t / HALF_PI * u.v[1].y;
        }
        case 9u: { return max(abs(x - c.x), abs(y - c.y) * asp); }
        case 10u: {
            let r = u.v[1].x;
            let ux = x - c.x;
            let uy = y - c.y;
            return star_dist(ux * cos(r) + uy * sin(r), -ux * sin(r) + uy * cos(r), floor(u.v[1].y), u.v[2].z);
        }
        case 11u: {
            let d = u.v[1].xy;
            let n = u.v[2].z;
            let across = select(x, y, d.x != 0.0);
            let idx = clamp(floor(across / c.x * n), 0.0, n - 1.0);
            return x * d.x + y * d.y + idx * c.y;
        }
        case 12u: {
            let d = u.v[1].xy;
            let n = u.v[2].z;
            let across = ((-x * d.y + y * d.x) - c.x) / c.y;
            let idx = clamp(floor(across * n), 0.0, n - 1.0);
            return x * d.x + y * d.y + abs(idx - (n - 1.0) / 2.0) * u.v[2].w;
        }
        case 13u: {
            // VR Iris Wipe: great-circle distance on the equirectangular sphere
            let e0 = u.v[2].z;
            let lat1 = HALF_PI - y / u.v[2].w * PI;
            let cc = u.v[1].x * sin(lat1) + u.v[1].y * cos(lat1) * cos((x / e0 * TAU - PI) - (c.x / e0 * TAU - PI));
            return acos(clamp(cc, -1.0, 1.0)) * (e0 / TAU);
        }
        default: { return ay; }
    }
}

fn gamma(v: vec4<f32>, g: f32) -> vec4<f32> {
    let m = max(v, vec4(0.0));
    return select(pow(m, vec4(g)), vec4(0.0), m <= vec4(0.0));
}

// One flat card (`motion::composite`): edge coverage, clamped bilinear sample.
fn card(t: texture_2d<f32>, x: f32, y: f32, w: f32, h: f32) -> vec4<f32> {
    let edge = min(min(x, w - x), min(y, h - y));
    let cov = clamp(edge + 0.5, 0.0, 1.0);
    if cov <= 0.0 {
        return vec4(0.0);
    }
    return bilinear(t, x, y) * cov;
}

// One flat card clipped to `r` (x0, y0, x1, y1) in its own pixels (`motion::composite`)
fn card_clip(t: texture_2d<f32>, x: f32, y: f32, r: vec4<f32>) -> vec4<f32> {
    let edge = min(min(x - r.x, r.z - x), min(y - r.y, r.w - y));
    let cov = clamp(edge + 0.5, 0.0, 1.0);
    if cov <= 0.0 {
        return vec4(0.0);
    }
    return bilinear(t, x, y) * cov;
}

// premultiplied `src` over `dst`
fn over(dst: vec4<f32>, src: vec4<f32>) -> vec4<f32> {
    return src + dst * (1.0 - src.a);
}

// `transitions::line_blur`
fn line_blur(t: texture_2d<f32>, x: f32, y: f32, dx: f32, dy: f32, n: u32) -> vec4<f32> {
    if n <= 1u || abs(dx) + abs(dy) < 0.5 {
        return bilinear(t, x, y);
    }
    var acc = vec4(0.0);
    for (var i = 0u; i < n; i++) {
        let k = f32(i) / f32(n - 1u) * 2.0 - 1.0;
        acc += bilinear(t, x + dx * k, y + dy * k);
    }
    return acc * (1.0 / f32(n));
}

// `transitions::zoom_blur` of one side zoomed by `z` about the centre (`v[0].xy`)
fn zoomed(t: texture_2d<f32>, x: f32, y: f32, z: f32) -> vec4<f32> {
    let c = u.v[0].xy;
    let sx = (x - c.x) / z + c.x;
    let sy = (y - c.y) / z + c.y;
    let dx = (sx - c.x) * u.v[1].x * 0.5;
    let dy = (sy - c.y) * u.v[1].x * 0.5;
    return line_blur(t, sx - dx, sy - dy, dx, dy, u32(u.v[1].y));
}

// `transitions::disc_blur`
fn disc_blur(t: texture_2d<f32>, x: f32, y: f32, r: f32, n: u32) -> vec4<f32> {
    if r < 0.5 || n <= 1u {
        return bilinear(t, x, y);
    }
    var acc = vec4(0.0);
    for (var i = 0u; i < n; i++) {
        let rr = r * sqrt((f32(i) + 0.5) / f32(n));
        let a = f32(i) * 2.399963;
        acc += bilinear(t, x + rr * cos(a), y + rr * sin(a));
    }
    return acc * (1.0 / f32(n));
}

// `transitions::spin_blur` of one side first turned by `r` about the centre (`v[0].xy`)
fn spun(t: texture_2d<f32>, x: f32, y: f32, r: f32) -> vec4<f32> {
    let c = u.v[0].xy;
    let s0 = sin(-r);
    let c0 = cos(-r);
    let sx = c.x + (x - c.x) * c0 - (y - c.y) * s0;
    let sy = c.y + (x - c.x) * s0 + (y - c.y) * c0;
    let ang = u.v[0].z;
    let n = u32(u.v[0].w);
    if n <= 1u || abs(ang) < 1e-4 {
        return bilinear(t, sx, sy);
    }
    var acc = vec4(0.0);
    for (var i = 0u; i < n; i++) {
        let a = (f32(i) / f32(n - 1u) - 0.5) * ang;
        let sa = sin(a);
        let ca = cos(a);
        acc += bilinear(t, c.x + (sx - c.x) * ca - (sy - c.y) * sa, c.y + (sx - c.x) * sa + (sy - c.y) * ca);
    }
    return acc * (1.0 / f32(n));
}

// Lights' `base`: the A→B mix, exact at its ends
fn base_mix(a: vec4<f32>, b: vec4<f32>, k: f32) -> vec4<f32> {
    if k <= 0.0 {
        return a;
    }
    if k >= 1.0 {
        return b;
    }
    return mix(a, b, k);
}

// `lights::blob`: soft round light
fn blob(p: vec2<f32>, c: vec2<f32>, r: f32) -> f32 {
    let d = p - c;
    return exp(-dot(d, d) / max(r * r, 1e-6));
}

fn add_light(c: vec4<f32>, rgb: vec4<f32>, k: f32) -> vec4<f32> {
    return vec4(c.rgb + rgb.rgb * k, min(c.a + max(k, 0.0), 1.0));
}

// Solarize's tone fold (`lights` "solarize")
fn sol(v: f32) -> f32 {
    let g = min(pow(max(v, 0.0), 1.0 / 2.2), 1.0);
    var s = g * 2.0;
    if g > 0.5 {
        s = (1.0 - g) * 2.0;
    }
    return pow(min(s, 1.0), 2.2);
}

// Glitch's `ab`: A / B sampled (clamped) at (x, y), mixed at `k`
fn ab(x: f32, y: f32, k: f32) -> vec4<f32> {
    if k <= 0.0 {
        return bilinear(ta, x, y);
    }
    if k >= 1.0 {
        return bilinear(tb, x, y);
    }
    let a = bilinear(ta, x, y);
    return a + (bilinear(tb, x, y) - a) * k;
}

// Glitch's `split`: red from (+d), blue from (-d)
fn rgb_split(x: f32, y: f32, d: f32, k: f32) -> vec4<f32> {
    let c = ab(x, y, k);
    if abs(d) < 0.25 {
        return c;
    }
    let r = ab(x + d, y, k);
    let b = ab(x - d, y, k);
    return vec4(r.r, c.g, b.b, max(max(c.a, r.a), b.a));
}

@fragment
fn fs(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {
    let ip = vec2<i32>(pos.xy);
    let a = textureLoad(ta, ip, 0);
    let b = textureLoad(tb, ip, 0);
    let w = u.head.z;
    let h = u.head.w;
    switch u32(u.head.x) {
        case 1u: {
            let p = u.v[0].x;
            return gamma(gamma(a, 1.0 / 2.2) * (1.0 - p) + gamma(b, 1.0 / 2.2) * p, 2.2);
        }
        case 2u: {
            return min(a * u.v[0].x + b * u.v[0].y, vec4(1.0));
        }
        case 4u: {
            // `wipe::wipe_px` at the field's signed distance to the threshold
            let d = field(pos.x, pos.y) - u.v[1].z;
            let s = (u.v[1].w + u.v[2].x) * 0.5;
            let border = u.v[2].y;
            let kb = 1.0 - sstep(-s, s, d);
            var ko = kb;
            if border > 0.0 {
                ko = 1.0 - sstep(border - s, border + s, d);
            }
            ko = max(ko, kb);
            return a * (1.0 - ko) + u.v[3] * (ko - kb) + b * kb;
        }
        case 5u: {
            // Push / Slide: B's card over A's, averaged over the motion-blur samples
            let n = clamp(u32(u.head.y), 1u, 12u);
            var acc = vec4(0.0);
            for (var i = 0u; i < n; i++) {
                let o = u.s[i];
                let ca = card(ta, pos.x - o.x, pos.y - o.y, w, h);
                let cb = card(tb, pos.x - o.z, pos.y - o.w, w, h);
                acc += cb + ca * (1.0 - cb.a);
            }
            return acc * (1.0 / f32(n));
        }
        case 6u: {
            // Dip to Color: A to the colour, hold, colour to B
            let p = u.v[0].x;
            let half = max(u.v[0].y, 1e-4);
            let col = u.v[1];
            if p < half {
                return mix(a, col, p / half);
            }
            if p > 1.0 - half {
                return mix(col, b, (p - (1.0 - half)) / half);
            }
            return col;
        }
        case 7u: {
            // Non-Additive Dissolve: the brighter of the faded A and B
            let fa = a * u.v[0].x;
            let fb = b * u.v[0].y;
            return select(fb, fa, luma(fa) >= luma(fb));
        }
        case 8u: {
            // Luma Fade: B shows through A's (or B's) luma order
            let l = pow(clamp(luma(select(a, b, u.v[0].y > 0.5)), 0.0, 1.0), 1.0 / 2.2);
            let g = select(1.0 - l, l, u.v[0].z > 0.5);
            let s = u.v[0].x;
            return mix(a, b, sstep(-s, s, u.v[0].w - g));
        }
        case 9u: {
            // Stretch Wipe: B, B smeared along the direction, then A
            let d = u.v[0];
            let s = pos.x * d.x + pos.y * d.y;
            if s < d.w {
                return b;
            }
            if s < d.w + d.z {
                let back = s - d.w;
                return mix(bilinear(tb, pos.x - d.x * back, pos.y - d.y * back), a, sstep(0.0, 1.0, back / d.z));
            }
            return a;
        }
        case 10u: {
            // Neon Wipe: a hard (anti-aliased) edge with a coloured glow added along it
            let n = u.v[0];
            let d = pos.x * n.x + pos.y * n.y - n.w;
            let s = u.v[2].z * 0.5;
            let kb = 1.0 - sstep(-s, s, d);
            let base = a * (1.0 - kb) + b * kb;
            let core = exp(-pow(d / (n.z * 0.08), 2.0));
            let halo = exp(-abs(d) / (n.z * 0.5));
            let k = (core * 1.5 + halo * 0.8) * u.v[2].x * u.v[2].y;
            return vec4(base.rgb + u.v[1].rgb * k, min(base.a + max(k, 0.0), 1.0));
        }
        case 11u: {
            // Mosaic: both pictures as blocks (sampled at the block centre), mixed per block
            let bs = u.v[0].x;
            if bs < 1.5 {
                return mix(a, b, u.v[0].y);
            }
            let bx = floor(pos.x / bs);
            let by = floor(pos.y / bs);
            var kk = u.v[0].y;
            if u.v[0].z > 0.5 {
                let r = hash(i32(bx), i32(by), 7u);
                kk = sstep(r - 0.15, r + 0.15, kk * 1.3 - 0.15);
            }
            let sx = (bx + 0.5) * bs;
            let sy = (by + 0.5) * bs;
            return mix(bilinear(ta, sx, sy), bilinear(tb, sx, sy), kk);
        }
        case 12u: {
            // Burn Alpha: A burns through (noise and its dark areas first) with a glowing edge
            let soft = u.v[0].x;
            let sc = u.v[0].z;
            let g = 0.55 * fbm(pos.x / sc, pos.y / sc, u32(u.v[0].y)) + 0.45 * (1.0 - pow(clamp(luma(a), 0.0, 1.0), 1.0 / 2.2));
            let d = g - u.v[0].w;
            let k = 1.0 - sstep(-soft * 0.3, soft * 0.3, d);
            let base = mix(a, b, k);
            let fade = u.v[2].x;
            let de = d / (soft * 0.6);
            let edge = exp(-de * de) * fade;
            var charred = 1.0;
            if d > 0.0 {
                charred = 1.0 - 0.6 * exp(-(d / soft) * (d / soft)) * fade;
            }
            let kk = edge * 2.0;
            return vec4(base.rgb * charred + u.v[1].rgb * kk, min(base.a + max(kk, 0.0), 1.0));
        }
        case 13u: {
            // Cross Zoom / Zoom Blur: both sides zoomed and streaked towards the centre
            let k = u.v[1].z;
            var za = vec4(0.0);
            var zb = vec4(0.0);
            if k < 1.0 {
                za = zoomed(ta, pos.x, pos.y, u.v[0].z);
            }
            if k > 0.0 {
                zb = zoomed(tb, pos.x, pos.y, u.v[0].w);
            }
            return mix(za, zb, k);
        }
        case 14u: {
            // Flash: a short flash of the colour over the cut
            var base = mix(a, b, u.v[0].x);
            if u.v[0].x <= 0.0 {
                base = a;
            } else if u.v[0].x >= 1.0 {
                base = b;
            }
            return mix(base, u.v[1], u.v[0].y);
        }
        case 15u: {
            // Light / Chroma Leak: three soft light blobs added over the midpoint mix
            let k = u.v[0].x;
            var c = mix(a, b, k);
            if k <= 0.0 {
                c = a;
            } else if k >= 1.0 {
                c = b;
            }
            for (var i = 0u; i < 3u; i++) {
                let s = u.s[i];
                let d2 = ((pos.x - s.x) * (pos.x - s.x) + (pos.y - s.y) * (pos.y - s.y)) / max(s.z * s.z, 1e-6);
                let g = exp(-d2) * u.v[0].y;
                c = vec4(c.rgb + u.v[1 + i].rgb * g, min(c.a + max(g, 0.0), 1.0));
            }
            return c;
        }
        case 16u: {
            // Directional Blur: both sides streaked along the direction, travelling across the cut
            let d = u.v[0];
            let n = u32(d.w);
            let sh = u.v[1].x;
            let p = u.v[1].y;
            let k = u.v[1].z;
            var ca = vec4(0.0);
            var cb = vec4(0.0);
            if k < 1.0 {
                ca = line_blur(ta, pos.x - d.x * sh * p, pos.y - d.y * sh * p, d.x * d.z, d.y * d.z, n);
            }
            if k > 0.0 {
                cb = line_blur(tb, pos.x + d.x * sh * (1.0 - p), pos.y + d.y * sh * (1.0 - p), d.x * d.z, d.y * d.z, n);
            }
            return mix(ca, cb, k);
        }
        case 17u: {
            // Lens Blur: A defocuses, B comes into focus
            let k = u.v[0].w;
            let n = u32(u.v[0].z);
            var ca = vec4(0.0);
            var cb = vec4(0.0);
            if k < 1.0 {
                ca = disc_blur(ta, pos.x, pos.y, u.v[0].x, n);
            }
            if k > 0.0 {
                cb = disc_blur(tb, pos.x, pos.y, u.v[0].y, n);
            }
            return mix(ca, cb, k);
        }
        case 18u: {
            // Radial Blur: both sides turned and spun about the centre
            let k = u.v[1].z;
            var ca = vec4(0.0);
            var cb = vec4(0.0);
            if k < 1.0 {
                ca = spun(ta, pos.x, pos.y, u.v[1].x);
            }
            if k > 0.0 {
                cb = spun(tb, pos.x, pos.y, u.v[1].y);
            }
            return mix(ca, cb, k);
        }
        case 19u: {
            // Light Sweep: a band of light crosses the frame, B behind it
            let n = u.v[0];
            let d = pos.x * n.x + pos.y * n.y - n.w;
            let c = mix(a, b, 1.0 - sstep(-n.z * 0.3, n.z * 0.3, d));
            let q = d / (n.z * 0.35);
            return add_light(c, u.v[1], exp(-q * q) * u.v[2].x * 2.0);
        }
        case 20u: {
            // Solarize: the midpoint mix with its tones folded over
            let c = base_mix(a, b, u.v[0].x);
            let s = vec4(sol(c.r) * c.a, sol(c.g) * c.a, sol(c.b) * c.a, c.a);
            return mix(c, s, u.v[0].y);
        }
        case 21u: {
            // Phosphor: A's highlights linger as a coloured afterglow
            let l = pow(clamp(luma(a), 0.0, 1.0), 1.0 / 2.2);
            return add_light(mix(a, b, u.v[0].x), u.v[1], l * l * u.v[0].y * 1.5);
        }
        case 22u: {
            // Burn Chroma: the midpoint mix burnt with a hue-cycling tint
            let c = base_mix(a, b, u.v[0].x);
            let g = u.v[0].y;
            let l = luma(c);
            return vec4(c.rgb * (vec3(1.0) + g * u.v[1].rgb) + l * g * vec3(0.3, 0.2, 0.1), c.a);
        }
        case 23u: {
            // Flare: core, halo, anamorphic streak and two ghosts travelling across the frame
            let f = u.v[0];
            let unit = u.v[2].x;
            let diag = u.v[2].y;
            let c = base_mix(a, b, u.v[2].w);
            let r = pos.xy - f.xy;
            let along = r.x * f.z + r.y * f.w;
            let across = -r.x * f.w + r.y * f.z;
            let core = blob(pos.xy, f.xy, unit * 0.06) * 3.0 + blob(pos.xy, f.xy, unit * 0.35) * 0.6;
            let streak = exp(-(abs(across) / (unit * 0.01))) * exp(-(abs(along) / (diag * 0.35))) * 1.5;
            let g = vec2(w, h) - f.xy;
            let ghost = blob(pos.xy, g, unit * 0.08) * 0.4 + blob(pos.xy, (g + f.xy) * 0.5, unit * 0.05) * 0.3;
            return add_light(c, u.v[1], (core + streak + ghost) * u.v[2].z);
        }
        case 24u: {
            // Stripe: staggered stripes wipe to B, each led by a bar of light
            let s = u.v[0];
            let e3 = u.v[2];
            let n = s.z;
            let bar = u.v[3].x;
            let i = clamp(floor(((pos.x * -s.y + pos.y * s.x) - e3.x) / max(e3.y - e3.x, 1.0) * n), 0.0, n - 1.0);
            let qi = clamp((s.w - 0.4 * i / n) / 0.6, 0.0, 1.0);
            let e = e3.z - bar + qi * (e3.w + 2.0 * bar);
            let d = pos.x * s.x + pos.y * s.y - e;
            let c = mix(a, b, 1.0 - sstep(-1.0, 1.0, d));
            var light = 0.0;
            if d >= 0.0 && d < bar {
                let q = 1.0 - d / bar;
                light = q * q * sstep(0.0, 0.1, qi) * (1.0 - sstep(0.9, 1.0, qi));
            }
            return add_light(c, u.v[1], light * 1.5);
        }
        case 27u: {
            // Split: A's halves slide apart over B, averaged over the motion-blur samples
            let n = clamp(u32(u.head.y), 1u, 12u);
            var lo = vec4(0.0, 0.0, w / 2.0, h);
            var hi = vec4(w / 2.0, 0.0, w, h);
            if u.v[0].x < 0.5 {
                lo = vec4(0.0, 0.0, w, h / 2.0);
                hi = vec4(0.0, h / 2.0, w, h);
            }
            var acc = vec4(0.0);
            for (var i = 0u; i < n; i++) {
                let o = u.s[i].xy;
                var c = card(tb, pos.x, pos.y, w, h);
                c = over(c, card_clip(ta, pos.x + o.x, pos.y + o.y, lo));
                c = over(c, card_clip(ta, pos.x - o.x, pos.y - o.y, hi));
                acc += c;
            }
            return acc * (1.0 / f32(n));
        }
        case 28u: {
            // Roll: both cards turned about the hub (B over A), averaged over the samples
            let n = clamp(u32(u.head.y), 1u, 12u);
            let hub = u.v[0].xy;
            let r = pos.xy - hub;
            var acc = vec4(0.0);
            for (var i = 0u; i < n; i++) {
                let sa = sin(u.s[i].x);
                let ca = cos(u.s[i].x);
                let sb = sin(u.s[i].y);
                let cb = cos(u.s[i].y);
                let la = hub + vec2(r.x * ca + r.y * sa, -r.x * sa + r.y * ca);
                let lb = hub + vec2(r.x * cb + r.y * sb, -r.x * sb + r.y * cb);
                acc += over(card(ta, la.x, la.y, w, h), card(tb, lb.x, lb.y, w, h));
            }
            return acc * (1.0 / f32(n));
        }
        case 25u: {
            // Whip's streak: `line_blur` of the already mixed picture (bound as A)
            return line_blur(ta, pos.x, pos.y, u.v[0].x, u.v[0].y, u32(u.v[0].z));
        }
        case 26u: {
            // Glitch: bands shifted sideways with an RGB split, swapping A/B band by band, and
            // occasional blocky corruption
            let amt = u.v[0].x;
            let frame = i32(u.v[0].y);
            let s = u32(u.v[0].z);
            let env = u.v[0].w;
            let k = u.v[1].x;
            let un = u.v[1].y;
            let band_h = h / (6.0 + 18.0 * hash(frame, 0, s));
            let band = i32(floor(pos.y / max(band_h, 1.0)));
            let r = hash(band, frame, s);
            var ox = 0.0;
            if r > 0.6 {
                ox = (hash(band, frame, s + 1u) - 0.5) * amt * env * w * 0.25;
            }
            let tau = 0.4 + 0.2 * hash(band, 9, s);
            let kk = select(0.0, 1.0, u.v[1].z > tau) * env + k * (1.0 - env);
            let c = rgb_split(pos.x - ox, pos.y, amt * env * 18.0 * un * max(r - 0.3, 0.0) * 2.0, kk);
            let ub = max(un, 0.2);
            let bx = i32(floor(pos.x / (24.0 * ub)));
            let by = i32(floor(pos.y / (12.0 * ub)));
            if hash(bx, by, s + u32(frame) * 3u) > 1.0 - 0.04 * amt * env {
                let v = hash(bx, by, s + 77u);
                return mix(c, vec4(v, 1.0 - v, v * 0.5, 1.0), 0.8);
            }
            return c;
        }
        default: {
            // (also Blur Dissolve: A and B were blurred on the effect stage)
            return mix(a, b, u.v[0].x);
        }
    }
}

// The whole scene: background, then one clock style per specialised pipeline.
//
// Clock coordinates are in digit units (a digit is 1.0 tall), y down, origin at the centre of
// the clock block. Signed distances are negative inside. Every style returns premultiplied
// colour, so the same code can be composited over a picture or over a transparent window.

override STYLE: u32 = 0u;

struct Glyph {
    a: vec4f, // x, y, scale, transition progress
    b: vec4f, // current layer, previous layer, half ink width, opacity
}

struct Scene {
    res: vec4f,     // width, height, seconds, pixels per unit
    clock: vec4f,   // centre in pixels, half size in units
    color: vec4f,
    accent: vec4f,
    accent2: vec4f,
    glass: vec4f,   // refraction, bevel, dispersion, frost
    glass2: vec4f,  // tint, shine, gooey, shimmer
    look: vec4f,    // opacity, shadow, glow, progress through the minute
    hands: vec4f,   // hour, minute, second in turns, seconds shown
    date: vec4f,    // centre and half size in units; zero width hides it
    bg_a: vec4f,    // uv scale, uv offset of the current picture
    bg_b: vec4f,    // same for the picture fading out
    bg: vec4f,      // fade, dim, blur in pixels, saturation
    misc: vec4f,    // glyph count, transition, transparent window, units per date capital
    glyphs: array<Glyph, 16>,
}

@group(0) @binding(0) var<uniform> u: Scene;
@group(0) @binding(1) var samp: sampler;
@group(0) @binding(2) var bg_a: texture_2d<f32>;
@group(0) @binding(3) var bg_b: texture_2d<f32>;
@group(0) @binding(4) var atlas: texture_2d_array<f32>;
@group(0) @binding(5) var date_tex: texture_2d<f32>;

const PI = 3.14159265;
const TAU = 6.28318531;
const CELL = vec2f(1.7, 1.5);
const DIAL_R = 1.7;

const LIQUID_GLASS = 0u;
const GLASS_PANEL = 1u;
const MINIMAL = 2u;
const FLIP = 3u;
const NEON = 4u;
const AURORA = 5u;
const WATER = 6u;
const DOT_MATRIX = 7u;
const SEGMENT = 8u;
const ECHO = 9u;
const ANALOG = 10u;
const ANALOG_GLASS = 11u;
const RINGS = 12u;

const MORPH = 0u;
const SLIDE = 1u;
const POP = 2u;

// ---------------------------------------------------------------- helpers

fn px() -> f32 { return u.res.w; }

fn cover(d: f32) -> f32 { return clamp(0.5 - d * px(), 0.0, 1.0); }

fn over(top: vec4f, under: vec4f) -> vec4f { return top + under * (1.0 - top.a); }

fn paint(c: vec3f, a: f32) -> vec4f { return vec4f(c * a, a); }

fn smin(a: f32, b: f32, k: f32) -> f32 {
    if (k <= 0.0) { return min(a, b); }
    let h = max(k - abs(a - b), 0.0) / k;
    return min(a, b) - h * h * k * 0.25;
}

fn hash(p: vec2f) -> f32 {
    var q = fract(vec3f(p.xyx) * 0.1031);
    q += dot(q, q.yzx + 33.33);
    return fract((q.x + q.y) * q.z);
}

fn noise(p: vec2f) -> f32 {
    let i = floor(p);
    let f = fract(p);
    let w = f * f * (3.0 - 2.0 * f);
    return mix(mix(hash(i), hash(i + vec2f(1.0, 0.0)), w.x),
               mix(hash(i + vec2f(0.0, 1.0)), hash(i + vec2f(1.0, 1.0)), w.x), w.y);
}

fn luma(c: vec3f) -> f32 { return dot(c, vec3f(0.299, 0.587, 0.114)); }

fn rot(p: vec2f, turns: f32) -> vec2f {
    let a = turns * TAU;
    let c = cos(a);
    let s = sin(a);
    return vec2f(c * p.x + s * p.y, -s * p.x + c * p.y);
}

fn sd_box(p: vec2f, half: vec2f, r: f32) -> f32 {
    let q = abs(p) - half + r;
    return length(max(q, vec2f(0.0))) + min(max(q.x, q.y), 0.0) - r;
}

fn sd_segment(p: vec2f, a: vec2f, b: vec2f) -> f32 {
    let pa = p - a;
    let ba = b - a;
    return length(pa - ba * clamp(dot(pa, ba) / dot(ba, ba), 0.0, 1.0));
}

// ---------------------------------------------------------------- background

// Bicubic B-spline in four taps. It hides the texel grid of the small mip levels used as blur.
fn smooth_sample(t: texture_2d<f32>, uv: vec2f, lod: f32) -> vec3f {
    let dim = vec2f(textureDimensions(t, 0)) / exp2(lod);
    let p = uv * dim - 0.5;
    let i = floor(p);
    let f = p - i;
    let f2 = f * f;
    let f3 = f2 * f;
    let w0 = (1.0 - f) * (1.0 - f) * (1.0 - f) / 6.0;
    let w1 = (4.0 - 6.0 * f2 + 3.0 * f3) / 6.0;
    let w3 = f3 / 6.0;
    let w2 = 1.0 - w0 - w1 - w3;
    let g0 = w0 + w1;
    let g1 = w2 + w3;
    let h0 = (i - 0.5 + w1 / g0) / dim;
    let h1 = (i + 1.5 + w3 / g1) / dim;
    let a = textureSampleLevel(t, samp, vec2f(h0.x, h0.y), lod).rgb;
    let b = textureSampleLevel(t, samp, vec2f(h1.x, h0.y), lod).rgb;
    let c = textureSampleLevel(t, samp, vec2f(h0.x, h1.y), lod).rgb;
    let d = textureSampleLevel(t, samp, vec2f(h1.x, h1.y), lod).rgb;
    return mix(mix(d, c, g0.x), mix(b, a, g0.x), g0.y);
}

fn picture(t: texture_2d<f32>, xf: vec4f, pos: vec2f, blur: f32) -> vec3f {
    let uv = pos / u.res.xy * xf.xy + xf.zw;
    let texels_per_px = f32(textureDimensions(t, 0).x) * xf.x / u.res.x;
    let lod = log2(max(blur * texels_per_px, 1.0));
    let top = f32(textureNumLevels(t) - 1u);
    if (lod < 0.5) {
        return textureSampleLevel(t, samp, uv, max(log2(texels_per_px), 0.0)).rgb;
    }
    // Blend two levels by hand: the bicubic weights only make sense on whole levels.
    let l = min(lod, top);
    let lo = floor(l);
    return mix(smooth_sample(t, uv, lo), smooth_sample(t, uv, min(lo + 1.0, top)), l - lo);
}

fn background(pos: vec2f, blur: f32) -> vec3f {
    let total = max(blur, u.bg.z);
    var c = picture(bg_a, u.bg_a, pos, total);
    if (u.bg.x < 1.0) {
        c = mix(picture(bg_b, u.bg_b, pos, total), c, u.bg.x);
    }
    c = mix(vec3f(luma(c)), c, u.bg.w);
    return max(c, vec3f(0.0)) * (1.0 - u.bg.y);
}

// ---------------------------------------------------------------- glyph fields

fn layer(index: f32, q: vec2f) -> f32 {
    let half = CELL * 0.5;
    let c = clamp(q, -half, half);
    let d = textureSampleLevel(atlas, samp, c / CELL + 0.5, i32(index), 0.0).r;
    return d + length(q - c);
}

fn glyph(g: Glyph, p: vec2f) -> f32 {
    let q = (p - g.a.xy) / g.a.z;
    let t = g.a.w;
    var d = 0.0;
    if (t >= 1.0) {
        d = layer(g.b.x, q);
    } else {
        switch u32(u.misc.y) {
            case SLIDE: {
                // The old digit drifts up while melting away, the new one condenses from below.
                let a = layer(g.b.y, q + vec2f(0.0, t * 0.5)) + t * 0.3;
                let b = layer(g.b.x, q - vec2f(0.0, (1.0 - t) * 0.5)) + (1.0 - t) * 0.3;
                d = smin(a, b, 0.06);
            }
            case POP: {
                let s = 1.0 - exp(-5.0 * t) * cos(11.0 * t) * 0.45;
                let a = layer(g.b.y, q) + min(t * 3.0, 1.0) * 0.4;
                let b = layer(g.b.x, q / s) * s + (1.0 - min(t * 5.0, 1.0)) * 0.3;
                d = min(a, b);
            }
            default: {
                // Blend the fields; the bulge keeps thin halfway shapes connected, like a drop.
                d = mix(layer(g.b.y, q), layer(g.b.x, q), t) - 0.045 * sin(PI * t);
            }
        }
    }
    return (d + (1.0 - g.b.w) * 0.2) * g.a.z;
}

fn digits(p: vec2f, gooey: f32) -> f32 {
    var d = 1e3;
    for (var i = 0u; i < u32(u.misc.x); i++) {
        let g = u.glyphs[i];
        // The ink lies inside this box, so glyphs further away than `d` cannot matter.
        let box = abs(p - g.a.xy) - vec2f(g.b.z + 0.06, 0.56) * g.a.z;
        if (length(max(box, vec2f(0.0))) > d + gooey) { continue; }
        d = smin(d, glyph(g, p), gooey);
    }
    return d;
}

fn date_field(p: vec2f) -> f32 {
    if (u.date.z <= 0.0) { return 1e3; }
    let q = p - u.date.xy;
    let c = clamp(q, -u.date.zw, u.date.zw);
    let d = textureSampleLevel(date_tex, samp, c / u.date.zw * 0.5 + 0.5, 0.0).r;
    return d * u.misc.w + length(q - c);
}

// ---------------------------------------------------------------- glass

fn light_dir() -> vec2f {
    let a = -2.2 + 0.7 * sin(u.res.z * 0.45 * u.glass2.w);
    return vec2f(cos(a), sin(a));
}

struct GlassSpec {
    bevel: f32,
    depth: f32,  // thickness below the bevel: how far light travels sideways
    frost: f32,  // blur in units
    tint: vec3f,
    tint_amount: f32,
}

// Shades a point inside a glass slab whose rim is rounded over `bevel`.
// `n` is the outward direction, the gradient of the distance field.
fn glass(p: vec2f, d: f32, n: vec2f, s: GlassSpec) -> vec4f {
    let k = 1.0 - clamp(-d / s.bevel, 0.0, 1.0);
    let k3 = k * k * k;
    // Squircle profile: flat in the middle, steep at the rim.
    let h = pow(max(1.0 - k3 * k, 1e-4), 0.25);
    let slope = min(k3 / pow(max(1.0 - k3 * k, 1e-3), 0.75), 5.0);
    // Snell's law for light entering from above, index 1.5.
    let into = atan(slope);
    let inside = asin(sin(into) / 1.5);
    let shift = (h * s.bevel + s.depth) * tan(into - inside) * u.glass.x;

    let at = u.clock.xy + p * px();
    let blur = s.frost * px();
    var col: vec3f;
    var alpha = 1.0;
    if (u.misc.z > 0.5) {
        // Nothing to refract in a transparent window; keep the rim and a milky body.
        col = s.tint;
        alpha = clamp(0.10 + s.tint_amount * 0.6 + 0.35 * k3, 0.0, 1.0);
    } else {
        let spread = u.glass.z * 0.22;
        let dir = -n * shift * px();
        col = vec3f(
            background(at + dir * (1.0 - spread), blur).r,
            background(at + dir, blur).g,
            background(at + dir * (1.0 + spread), blur).b,
        );
        // Glass gathers light: lift the mids a little so it reads as a lit object.
        col = pow(col, vec3f(0.86)) * 1.08;
        col = mix(col, s.tint, s.tint_amount);
    }

    let l = light_dir();
    let facing = dot(n, l);
    let shine = u.glass2.y;
    // Thin bright rim, strongest towards the light and, as in real glass, opposite to it.
    let rim_w = max(1.1, px() * 0.0075);
    let rim = exp(-pow((d * px() + rim_w) / rim_w, 2.0));
    let rim_i = 0.16 + pow(abs(facing), 2.5) * select(0.62, 1.0, facing > 0.0);
    // Broad sheen over the bevel and shade on the far side.
    let nz = normalize(vec3f(n * slope, 1.0));
    let sheen = pow(max(dot(nz, normalize(vec3f(l, 0.75))), 0.0), 18.0) * 0.38;
    let shade = k * k * (0.10 + max(-facing, 0.0) * 0.26);
    let light = clamp((rim * rim_i + sheen) * shine, 0.0, 1.0);
    return over(paint(vec3f(1.0), light), vec4f(col * (1.0 - shade) * alpha, alpha));
}

fn digits_normal(p: vec2f, k: f32) -> vec2f {
    let e = max(0.011, 1.2 / px());
    let g = vec2f(digits(p + vec2f(e, 0.0), k) - digits(p - vec2f(e, 0.0), k),
                  digits(p + vec2f(0.0, e), k) - digits(p - vec2f(0.0, e), k));
    return g / max(length(g), 1e-5);
}

fn shadow(d: f32, softness: f32) -> vec4f {
    let a = 1.0 - smoothstep(-softness * 0.5, softness, d);
    return vec4f(0.0, 0.0, 0.0, a * a * u.look.y);
}

// ---------------------------------------------------------------- styles

fn plain_date(p: vec2f) -> vec4f {
    return paint(u.color.rgb, cover(date_field(p)) * 0.92);
}

fn liquid_glass(p: vec2f) -> vec4f {
    let k = u.glass2.z;
    let d = digits(p, k);
    let edge = cover(d);
    // The slab floats above the wallpaper: a soft shadow, kept outside the glass.
    var out = shadow(digits(p - vec2f(0.0, 0.05), k), 0.2) * (1.0 - edge);
    let date = date_field(p);
    out = over(out, shadow(date - 0.01, 0.07) * 0.6);
    if (edge > 0.0) {
        let s = GlassSpec(u.glass.y, 0.16, u.glass.w * 0.22, vec3f(1.0), u.glass2.x);
        out = over(glass(p, min(d, 0.0), digits_normal(p, k), s) * edge, out);
    }
    return over(plain_date(p), out);
}

fn panel_field(p: vec2f) -> f32 {
    return sd_box(p, u.clock.zw + vec2f(0.42, 0.34), 0.46);
}

fn glass_panel(p: vec2f) -> vec4f {
    let d = panel_field(p);
    let edge = cover(d);
    var out = shadow(panel_field(p - vec2f(0.0, 0.08)), 0.45) * (1.0 - edge);
    if (edge > 0.0) {
        let e = 0.004;
        let n = normalize(vec2f(panel_field(p + vec2f(e, 0.0)) - panel_field(p - vec2f(e, 0.0)),
                                panel_field(p + vec2f(0.0, e)) - panel_field(p - vec2f(0.0, e)))
                          + vec2f(1e-6, 0.0));
        // Dark glass under white digits and the other way round, so they stay readable.
        let tint = select(vec3f(0.05, 0.06, 0.09), vec3f(1.0), luma(u.color.rgb) < 0.5);
        let s = GlassSpec(u.glass.y * 1.6, 0.3, 0.06 + u.glass.w * 0.5, tint, 0.10 + u.glass2.x * 0.8);
        out = over(glass(p, min(d, 0.0), n, s) * edge, out);
    }
    let ink = min(digits(p, 0.0), date_field(p));
    return over(paint(u.color.rgb, cover(ink) * 0.96), out);
}

fn minimal(p: vec2f) -> vec4f {
    let d = min(digits(p, 0.0), date_field(p));
    let s = min(digits(p - vec2f(0.0, 0.02), 0.0), date_field(p - vec2f(0.0, 0.01)));
    return over(paint(u.color.rgb, cover(d)), shadow(s, 0.16) * 0.8);
}

// One face of a flip card: `q` is local to the card, `index` the digit printed on it.
fn card(q: vec2f, index: f32, lit: f32) -> vec4f {
    let half = vec2f(0.47, 0.70);
    let a = cover(sd_box(q, half, 0.1));
    var c = mix(vec3f(0.19, 0.195, 0.21), vec3f(0.085, 0.088, 0.10), smoothstep(-0.7, 0.7, q.y));
    // Fine top edge catching the light.
    c += 0.10 * smoothstep(-0.655, -0.70, q.y);
    c = mix(c, vec3f(0.96, 0.955, 0.94), clamp(0.5 - layer(index, q) * px(), 0.0, 1.0));
    return paint(c * lit, a);
}

fn flip(p: vec2f) -> vec4f {
    var out = vec4f(0.0);
    for (var i = 0u; i < u32(u.misc.x); i++) {
        let g = u.glyphs[i];
        let q = (p - g.a.xy) / g.a.z;
        if (g.b.x >= 10.0) {
            let d = glyph(g, p);
            out = over(over(paint(u.color.rgb, cover(d)), shadow(d, 0.1) * 0.5), out);
            continue;
        }
        if (abs(q.x) > 0.85 || abs(q.y) > 1.15) { continue; }
        var c = shadow(sd_box(q - vec2f(0.0, 0.07), vec2f(0.45, 0.68), 0.1), 0.3) * 1.4;
        let t = g.a.w;
        let angle = t * PI;
        let up = q.y < 0.0;
        // Behind the flap: the new digit above the hinge, the old one below.
        let behind = select(g.b.y, g.b.x, up || t >= 1.0);
        let falling = sin(angle) * select(0.0, 1.0, t < 1.0);
        c = over(card(q, behind, 1.0 - falling * select(0.45, 0.2, up)), c);
        if (t < 1.0) {
            let squash = cos(angle);
            let reach = abs(squash) * 0.70;
            let on_flap = select(!up && (squash < 0.0), (squash > 0.0), up);
            if (on_flap && abs(q.y) < reach + 0.02) {
                // Perspective: the free edge swings towards the viewer and looks wider.
                let depth = 1.0 + 0.16 * falling * abs(q.y) / max(reach, 1e-3);
                let src = vec2f(q.x / depth, q.y / max(abs(squash), 1e-3));
                let lit = select(1.0 - 0.35 * falling, 1.0 + 0.25 * falling, up);
                c = over(card(src, select(g.b.x, g.b.y, up), lit), c);
            }
        }
        // Hinge: a hairline with small axle pins at both sides.
        let hair = smoothstep(0.012 + 1.0 / (px() * g.a.z), 0.012, abs(q.y)) * step(abs(q.x), 0.47);
        c = over(vec4f(0.0, 0.0, 0.0, 0.85 * hair), c);
        let pin = cover((sd_box(vec2f(abs(q.x) - 0.455, q.y), vec2f(0.022, 0.075), 0.012)) * g.a.z);
        c = over(paint(vec3f(0.30, 0.305, 0.32), pin), c);
        out = over(c, out);
    }
    return over(minimal_date(p), out);
}

fn minimal_date(p: vec2f) -> vec4f {
    let d = date_field(p);
    return over(paint(u.color.rgb, cover(d)), shadow(date_field(p - vec2f(0.0, 0.01)), 0.12) * 0.8);
}

// Additive light: alpha stays low so the wallpaper shines through.
fn emit(c: vec3f, i: f32) -> vec4f { return vec4f(c * i, clamp(i * 0.35, 0.0, 1.0)); }

fn neon_tube(d: f32, color: vec3f, power: f32) -> vec4f {
    let glow = u.look.z * power;
    let halo = exp(-max(d, 0.0) * 5.0) * 0.42 + exp(-max(d, 0.0) * 16.0) * 0.55;
    var out = emit(color, halo * glow);
    // White-hot core fading to the gas colour at the glass wall.
    let core = smoothstep(0.004, -0.034, d);
    let hot = mix(color, vec3f(1.0), 0.35 + 0.6 * core) * (0.25 + 0.75 * power);
    return over(paint(hot, cover(d - 0.006)), out);
}

fn neon(p: vec2f) -> vec4f {
    let t = u.res.z;
    // Mostly steady, with a rare double flicker.
    let beat = floor(t * 18.0);
    let faulty = step(0.985, hash(vec2f(floor(t * 0.6), 3.0)));
    let power = 1.0 - 0.06 * noise(vec2f(t * 9.0, 0.0)) - 0.6 * faulty * step(0.5, hash(vec2f(beat, 7.0)));
    // Behind the tubes: a dark backing so the light has something to glow against.
    let d = digits(p, 0.0);
    let dt = date_field(p);
    let back = vec4f(0.0, 0.0, 0.0, min(1.3 * u.look.y, 0.8) * exp(-max(min(d, dt), 0.0) * 3.2));
    var out = over(neon_tube(d, u.accent.rgb, power), back);
    let small = mix(u.accent2.rgb, vec3f(1.0), 0.78);
    out = over(emit(u.accent2.rgb, exp(-max(dt, 0.0) * 14.0) * 0.5 * u.look.z), out);
    return over(paint(small, cover(dt - 0.002)), out);
}

fn flow_color(p: vec2f) -> vec3f {
    let t = u.res.z * 0.22;
    let w = vec2f(noise(p * 1.1 + vec2f(t, -t)), noise(p * 1.1 + vec2f(5.0 - t, t)));
    let x = p.x * 0.28 - p.y * 0.22 + w.x * 1.1 + t * 0.7;
    let y = p.y * 0.9 + w.y * 1.4 - t * 0.5;
    var c = mix(u.accent.rgb, u.accent2.rgb, 0.5 + 0.5 * sin(x * 4.0));
    c = mix(c, vec3f(1.0, 0.55, 0.85), 0.45 * smoothstep(0.2, 1.0, sin(y * 3.1)));
    return mix(c, vec3f(0.65, 1.0, 0.95), 0.40 * smoothstep(0.3, 1.0, sin(x * 3.0 + y * 2.0)));
}

fn aurora(p: vec2f) -> vec4f {
    let d = digits(p, 0.0);
    let dt = date_field(p);
    let c = flow_color(p);
    let glow = exp(-max(d, 0.0) * 4.5) * 0.40 * u.look.z;
    var out = over(emit(c, glow), shadow(digits(p - vec2f(0.0, 0.04), 0.0), 0.3) * 0.8);
    // A lit upper edge gives the ribbon some body.
    let up = digits(p - vec2f(0.0, 0.02), 0.0) - d;
    let edge = smoothstep(-0.10, 0.0, d) * clamp(up * 30.0, -0.5, 1.0);
    out = over(paint(clamp(c * 1.12 + edge * 0.28, vec3f(0.0), vec3f(1.0)), cover(d)), out);
    return over(minimal_date(p), over(out, shadow(dt, 0.1) * 0.5));
}

fn water(p: vec2f) -> vec4f {
    let t = u.res.z;
    let d = digits(p, 0.02);
    let edge = cover(d);
    var out = shadow(digits(p - vec2f(0.0, 0.05), 0.02), 0.22) * (1.0 - edge);
    if (edge > 0.0) {
        let n = digits_normal(p, 0.02);
        let s = GlassSpec(0.07, 0.10, 0.02, vec3f(1.0), 0.10);
        var c = glass(p, min(d, 0.0), n, s);
        // The tank fills once a minute.
        let h = u.clock.w;
        let level = mix(h + 0.06, -h - 0.04, u.look.w);
        let y1 = level + 0.030 * sin(p.x * 4.2 + t * 2.1) + 0.018 * sin(p.x * 9.0 - t * 3.1);
        let y2 = level + 0.034 * sin(p.x * 3.6 - t * 1.6 + 2.0) + 0.014 * sin(p.x * 8.0 + t * 2.3);
        let depth = clamp((p.y - level) / (2.0 * h), 0.0, 1.0);
        let deep = mix(u.accent.rgb * 1.08, u.accent2.rgb * 0.72, depth);
        c = over(paint(deep * 0.8, cover(y2 - p.y) * 0.55 * c.a), c);
        // Light ripples wander through the water.
        let w = noise(p * 6.0 + vec2f(t * 0.6, t * 0.9)) + noise(p * 11.0 - vec2f(t * 0.8, 0.0)) * 0.5;
        let caustic = pow(1.0 - abs(w - 0.75), 10.0) * 0.28;
        c = over(paint(min(deep + caustic, vec3f(1.0)), cover(y1 - p.y) * 0.86), c);
        let crest = exp(-abs(p.y - y1) * 55.0) * 0.55;
        c = over(paint(vec3f(1.0), crest), c);
        // Keep the glass wall visible in front of the water.
        let l = light_dir();
        let wall = exp(-pow(d * px() + 1.5, 2.0) / 3.0) * (0.25 + 0.6 * pow(abs(dot(n, l)), 2.0));
        c = over(paint(vec3f(1.0), clamp(wall, 0.0, 1.0)), c);
        out = over(c * edge, out);
    }
    return over(minimal_date(p), out);
}

fn dot_matrix(p: vec2f) -> vec4f {
    let pitch = 0.088;
    let cell = floor(p / pitch);
    let c = (cell + 0.5) * pitch;
    let d = digits(c, 0.0);
    let on = smoothstep(0.030, -0.030, d);
    let t = u.res.z;
    // A slow wave of brightness and colour crosses the board.
    let wave = 0.5 + 0.5 * sin(c.x * 1.6 + c.y * 2.2 - t * 1.4);
    let twinkle = noise(vec2f(cell) * 0.7 + t * 0.8);
    let col = mix(u.accent.rgb, u.accent2.rgb, wave);
    let r = pitch * (0.13 + 0.33 * on * (0.86 + 0.14 * twinkle));
    let q = p - c;
    let dot = cover(length(q) - r);
    let inside = sd_box(p, u.clock.zw + vec2f(0.34, 0.26), 0.12);
    let idle = paint(u.color.rgb, dot * 0.16 * (1.0 - on) * smoothstep(0.02, -0.3, inside));
    let board = vec4f(0.0, 0.0, 0.0, min(1.7 * u.look.y, 0.85) * smoothstep(0.25, -0.22, inside));
    var out = over(idle, board);
    let halo = exp(-max(digits(p, 0.0), 0.0) * 7.0) * 0.22 * u.look.z;
    out = over(emit(col, halo), out);
    let bulb = mix(col, vec3f(1.0), 0.45 * smoothstep(r, 0.0, length(q + r * 0.25)));
    out = over(paint(bulb, dot * on), out);
    return over(minimal_date(p), out);
}

const SEGMENTS = array<u32, 10>(0x3fu, 0x06u, 0x5bu, 0x4fu, 0x66u, 0x6du, 0x7du, 0x07u, 0x7fu, 0x6fu);

fn bar(p: vec2f, half: f32) -> f32 {
    let q = abs(p);
    return max(q.y - 0.055, (q.x + q.y - half) * 0.7071);
}

// Distance to segment `i`, in the usual a..g order.
fn segment(q: vec2f, i: u32) -> f32 {
    let w = 0.235;
    let gap = 0.012;
    switch i {
        case 0u: { return bar(q - vec2f(0.0, -0.445), w - gap); }
        case 1u: { return bar((q - vec2f(w, -0.2225)).yx, 0.2225 - gap); }
        case 2u: { return bar((q - vec2f(w, 0.2225)).yx, 0.2225 - gap); }
        case 3u: { return bar(q - vec2f(0.0, 0.445), w - gap); }
        case 4u: { return bar((q - vec2f(-w, 0.2225)).yx, 0.2225 - gap); }
        case 5u: { return bar((q - vec2f(-w, -0.2225)).yx, 0.2225 - gap); }
        default: { return bar(q, w - gap); }
    }
}

fn segment_led(p: vec2f) -> vec4f {
    let board = sd_box(p, u.clock.zw + vec2f(0.30, 0.26), 0.16);
    var out = shadow(board - 0.02, 0.4);
    out = over(paint(vec3f(0.025, 0.027, 0.034), cover(board) * 0.82), out);
    out = over(paint(vec3f(1.0), 0.10 * exp(-pow(board * px() + 1.0, 2.0))), out);
    var glow = 0.0;
    var lit = 0.0;
    var ghost = 0.0;
    for (var i = 0u; i < u32(u.misc.x); i++) {
        let g = u.glyphs[i];
        var q = (p - g.a.xy) / g.a.z;
        if (abs(q.x) > 1.3 || abs(q.y) > 1.4) { continue; }
        if (g.b.x < 10.0) {
            q.x += q.y * 0.09; // displays lean a little
            let now = SEGMENTS[u32(g.b.x)];
            let was = SEGMENTS[u32(g.b.y)];
            for (var s = 0u; s < 7u; s++) {
                let d = segment(q, s) * g.a.z;
                // Segments light up at once and fade out slowly, like phosphor.
                let a = f32((now >> s) & 1u);
                let b = f32((was >> s) & 1u) * (1.0 - g.a.w);
                let power = max(a, b);
                lit = max(lit, cover(d) * power);
                ghost = max(ghost, cover(d));
                glow += exp(-max(d, 0.0) * 11.0) * power * 0.22;
            }
        } else {
            let d = glyph(g, p);
            lit = max(lit, cover(d));
            glow += exp(-max(d, 0.0) * 11.0) * 0.3;
        }
    }
    let inside = cover(board);
    out = over(paint(u.accent.rgb, ghost * 0.07), out);
    out = over(emit(u.accent.rgb, min(glow, 1.4) * 0.55 * u.look.z * (0.35 + 0.65 * inside)), out);
    out = over(paint(mix(u.accent.rgb, vec3f(1.0), 0.28), lit), out);
    let dt = date_field(p);
    return over(paint(mix(u.accent.rgb, vec3f(1.0), 0.4), cover(dt) * 0.9), out);
}

fn echo(p: vec2f) -> vec4f {
    let d = digits(p, 0.0);
    let t = u.res.z;
    let spacing = 0.085;
    var out = shadow(d, 0.5) * 0.7;
    if (d > 0.0) {
        // Contour lines of the distance field travel outwards and thin out.
        let reach = 0.75;
        let x = d / spacing - t * 0.55;
        let line = abs(fract(x) - 0.5) * spacing;
        let fade = pow(clamp(1.0 - d / reach, 0.0, 1.0), 1.6);
        let w = mix(0.002, 0.011, fade);
        let c = mix(u.accent2.rgb, u.accent.rgb, fade);
        out = over(paint(c, clamp(0.5 - (line - w) * px(), 0.0, 1.0) * fade * 0.9), out);
        out = over(emit(u.accent.rgb, exp(-d * 9.0) * 0.25 * u.look.z), out);
    }
    out = over(paint(u.color.rgb, cover(d)), out);
    let dt = date_field(p);
    // Clear the waves around the date.
    out *= smoothstep(0.03, 0.12, dt);
    return over(minimal_date(p), out);
}

fn hand(p: vec2f, turns: f32, tail: f32, tip: f32, w: f32) -> f32 {
    return sd_segment(rot(p, turns), vec2f(0.0, tail), vec2f(0.0, -tip)) - w;
}

fn dial_marks(p: vec2f, r: f32) -> vec2f {
    let a = atan2(p.x, -p.y) / TAU;
    let hour = rot(p, round(a * 12.0) / 12.0);
    let minute = rot(p, round(a * 60.0) / 60.0);
    let big = sd_segment(hour, vec2f(0.0, -r * 0.90), vec2f(0.0, -r * 0.77)) - 0.022;
    let small = sd_segment(minute, vec2f(0.0, -r * 0.90), vec2f(0.0, -r * 0.865)) - 0.008;
    return vec2f(big, small);
}

fn analog_hands(p: vec2f, ink: vec3f, under: vec4f) -> vec4f {
    let h = u.hands;
    let r = DIAL_R;
    var out = under;
    let o = vec2f(0.015, 0.045);
    let hour_s = hand(p - o, h.x, 0.0, r * 0.48, 0.055);
    let minute_s = hand(p - o * 1.4, h.y, 0.0, r * 0.74, 0.04);
    out = over(shadow(min(hour_s, minute_s), 0.10) * 1.3, out);
    out = over(paint(ink, cover(hand(p, h.x, -0.16, r * 0.48, 0.055))), out);
    out = over(paint(ink, cover(hand(p, h.x, 0.0, 0.2, 0.018))), out);
    out = over(paint(ink, cover(hand(p, h.y, -0.16, r * 0.74, 0.04))), out);
    out = over(paint(ink, cover(hand(p, h.y, 0.0, 0.2, 0.018))), out);
    if (h.w > 0.5) {
        out = over(shadow(hand(p - o * 1.8, h.z, 0.3, r * 0.84, 0.010), 0.06), out);
        out = over(paint(u.accent.rgb, cover(hand(p, h.z, 0.3, r * 0.84, 0.011))), out);
        out = over(paint(u.accent.rgb, cover(length(p) - 0.062)), out);
    } else {
        out = over(paint(ink, cover(length(p) - 0.062)), out);
    }
    return over(paint(vec3f(0.08), cover(length(p) - 0.022)), out);
}

// The date sits inside the dial, in the lower half.
fn dial_date(p: vec2f, ink: vec3f) -> vec4f {
    return paint(ink, cover(date_field(p)) * 0.75);
}

fn analog(p: vec2f) -> vec4f {
    let r = DIAL_R;
    let d = length(p) - r;
    let dark = luma(u.color.rgb) > 0.5;
    let face = select(vec3f(0.975, 0.97, 0.955), vec3f(0.075, 0.08, 0.095), dark);
    let ink = select(vec3f(0.09), vec3f(0.96), dark);
    var out = shadow(length(p - vec2f(0.0, 0.10)) - r, 0.5);
    let shade = 1.0 + 0.10 * (-p.y - p.x * 0.4) / r;
    out = over(paint(face * shade, cover(d)), out);
    // Bezel: a fine bright ring with a darker lip inside.
    out = over(paint(mix(face, vec3f(0.5), 0.35), cover(abs(d + 0.02) - 0.012)), out);
    let m = dial_marks(p, r);
    out = over(paint(ink, cover(m.y) * 0.45), out);
    out = over(paint(ink, cover(m.x)), out);
    out = over(dial_date(p, ink), out);
    return analog_hands(p, ink, out);
}

fn analog_glass(p: vec2f) -> vec4f {
    let r = DIAL_R;
    let d = length(p) - r;
    let edge = cover(d);
    var out = shadow(length(p - vec2f(0.0, 0.09)) - r, 0.5) * (1.0 - edge);
    if (edge > 0.0) {
        let tint = select(vec3f(0.05, 0.06, 0.09), vec3f(1.0), luma(u.color.rgb) < 0.5);
        let s = GlassSpec(u.glass.y * 2.4, 0.34, 0.01 + u.glass.w * 0.4, tint, u.glass2.x);
        out = over(glass(p, min(d, 0.0), p / max(length(p), 1e-4), s) * edge, out);
    }
    let ink = u.color.rgb;
    let m = dial_marks(p, r * 0.97);
    out = over(paint(ink, cover(m.y) * 0.55), out);
    out = over(paint(ink, cover(m.x) * 0.95), out);
    out = over(dial_date(p, ink), out);
    return analog_hands(p, ink, out);
}

fn ring(p: vec2f, r: f32, w: f32, turns: f32, a: vec3f, b: vec3f) -> vec4f {
    let d = abs(length(p) - r) - w;
    var out = paint(u.color.rgb, cover(d) * 0.13);
    let f = fract(turns);
    let angle = fract(atan2(p.x, -p.y) / TAU + 1.0);
    let head = rot(p, f) - vec2f(0.0, -r);
    let start = p - vec2f(0.0, -r);
    var arc = min(length(head), length(start)) - w;
    if (angle < f) { arc = min(arc, d); }
    let along = select(0.0, angle / max(f, 1e-3), angle < f);
    let c = mix(a, b, clamp(along, 0.0, 1.0));
    out = over(emit(c, exp(-max(arc, 0.0) * 12.0) * 0.30 * u.look.z), out);
    // The head keeps the end colour and casts a small shadow on its own tail.
    let hd = length(head) - w;
    out = over(paint(c, cover(arc)), out);
    if (f > 0.04) { out = over(vec4f(0.0, 0.0, 0.0, 0.25 * exp(-max(hd, 0.0) * 22.0) * cover(d) * step(angle, f)), out); }
    return over(paint(mix(b, vec3f(1.0), 0.18), cover(hd)), out);
}

fn rings(p: vec2f) -> vec4f {
    let r = DIAL_R;
    let w = 0.062;
    let back = vec4f(0.0, 0.0, 0.0, 0.42 * u.look.y * smoothstep(0.5, -0.3, length(p) - r));
    let third = mix(u.accent.rgb, vec3f(1.0, 0.45, 0.65), 0.65);
    var out = over(ring(p, r - 0.07, w, u.hands.x, u.accent.rgb * 0.75, u.accent.rgb), back);
    out = over(ring(p, r - 0.25, w, u.hands.y, u.accent2.rgb * 0.75, u.accent2.rgb), out);
    if (u.hands.w > 0.5) {
        out = over(ring(p, r - 0.43, w, u.hands.z, third * 0.75, third), out);
    }
    let d = min(digits(p, 0.0), date_field(p));
    return over(paint(u.color.rgb, cover(d)), out);
}

// ---------------------------------------------------------------- entry points

struct Varying {
    @builtin(position) pos: vec4f,
}

@vertex
fn vs_full(@builtin(vertex_index) i: u32) -> Varying {
    let uv = vec2f(f32((i << 1u) & 2u), f32(i & 2u));
    return Varying(vec4f(uv * 2.0 - 1.0, 0.0, 1.0));
}

@vertex
fn vs_clock(@builtin(vertex_index) i: u32) -> Varying {
    // Room for shadows and glow around the block.
    let corner = vec2f(f32(i & 1u), f32(i >> 1u)) * 2.0 - 1.0;
    let at = u.clock.xy + corner * (u.clock.zw + 1.05) * px();
    let ndc = at / u.res.xy * 2.0 - 1.0;
    return Varying(vec4f(ndc.x, -ndc.y, 0.0, 1.0));
}

@fragment
fn fs_background(v: Varying) -> @location(0) vec4f {
    // Dither: gradients would band visibly in 8 bits.
    let n = (hash(v.pos.xy) - 0.5) / 255.0;
    return vec4f(background(v.pos.xy, 0.0) + n, 1.0);
}

@fragment
fn fs_clock(v: Varying) -> @location(0) vec4f {
    let p = (v.pos.xy - u.clock.xy) / px();
    var c: vec4f;
    switch STYLE {
        case GLASS_PANEL: { c = glass_panel(p); }
        case MINIMAL: { c = minimal(p); }
        case FLIP: { c = flip(p); }
        case NEON: { c = neon(p); }
        case AURORA: { c = aurora(p); }
        case WATER: { c = water(p); }
        case DOT_MATRIX: { c = dot_matrix(p); }
        case SEGMENT: { c = segment_led(p); }
        case ECHO: { c = echo(p); }
        case ANALOG: { c = analog(p); }
        case ANALOG_GLASS: { c = analog_glass(p); }
        case RINGS: { c = rings(p); }
        default: { c = liquid_glass(p); }
    }
    // Shadows and glows fade to nothing before the quad ends.
    let rim = (u.clock.zw + 1.05 - abs(p)) / 0.35;
    return c * clamp(min(rim.x, rim.y), 0.0, 1.0) * u.look.x;
}

// Animated backgrounds. They are soft by design, so they are drawn into a small floating point
// texture and scaled up; that keeps a 4K desktop cheap and gives the glass something to sample.

struct Effect {
    a: vec4f, // seconds, effect, aspect ratio, unused
    colors: array<vec4f, 4>,
}

@group(0) @binding(0) var<uniform> e: Effect;

fn hash2(p: vec2f) -> f32 {
    var q = fract(vec3f(p.xyx) * 0.1031);
    q += dot(q, q.yzx + 33.33);
    return fract((q.x + q.y) * q.z);
}

fn vnoise(p: vec2f) -> f32 {
    let i = floor(p);
    let f = fract(p);
    let w = f * f * f * (f * (f * 6.0 - 15.0) + 10.0);
    return mix(mix(hash2(i), hash2(i + vec2f(1.0, 0.0)), w.x),
               mix(hash2(i + vec2f(0.0, 1.0)), hash2(i + vec2f(1.0, 1.0)), w.x), w.y);
}

fn fbm(p: vec2f) -> f32 {
    var q = p;
    var a = 0.5;
    var s = 0.0;
    for (var i = 0; i < 4; i++) {
        s += a * vnoise(q);
        q = mat2x2f(1.6, 1.2, -1.2, 1.6) * q + 7.3;
        a *= 0.5;
    }
    return s / 0.9375;
}

fn ramp(x: f32) -> vec3f {
    let t = clamp(x, 0.0, 1.0) * 3.0;
    let i = min(u32(t), 2u);
    let f = t - f32(i);
    return mix(e.colors[i].rgb, e.colors[i + 1u].rgb, f * f * (3.0 - 2.0 * f));
}

fn aurora(p: vec2f, t: f32) -> vec3f {
    var c = mix(e.colors[0].rgb * 0.55, e.colors[0].rgb * 1.25, 1.0 - p.y);
    for (var i = 0; i < 3; i++) {
        let k = f32(i);
        // Each curtain hangs from a wandering line and fades upwards in vertical rays.
        let sway = fbm(vec2f(p.x * (1.1 + k * 0.4) + t * 0.05 * (k + 1.0), t * 0.06 + k * 9.0));
        let base = 0.28 + k * 0.15 + sway * 0.42;
        let h = base - p.y;
        let rays = 0.55 + 0.45 * vnoise(vec2f(p.x * 13.0 + sway * 7.0 + t * 0.25, k * 5.0 + t * 0.12));
        let body = smoothstep(-0.035, 0.03, h) * exp(-max(h, 0.0) * (4.6 - k * 0.7)) * rays;
        c += mix(e.colors[2].rgb, e.colors[i + 1].rgb, clamp(h * 3.5, 0.0, 1.0)) * body * (0.80 - k * 0.14);
    }
    return c / (1.0 + c * 0.18);
}

fn mesh(p: vec2f, t: f32) -> vec3f {
    var sum = vec3f(0.0);
    var weight = 0.0;
    for (var i = 0; i < 6; i++) {
        let k = f32(i);
        let at = vec2f(0.5 + 0.48 * sin(t * (0.11 + k * 0.017) + k * 2.4),
                       0.5 + 0.48 * cos(t * (0.13 - k * 0.012) + k * 1.7));
        let d = p - at;
        let w = 1.0 / (0.012 + pow(dot(d, d), 1.35));
        sum += e.colors[i % 4].rgb * w;
        weight += w;
    }
    return sum / weight;
}

fn lava(p: vec2f, t: f32) -> vec3f {
    let q = vec2f((p.x - 0.5) * e.a.z, p.y);
    var f = 0.0;
    for (var i = 0; i < 9; i++) {
        let k = f32(i);
        let x = (hash2(vec2f(k, 1.0)) - 0.5) * e.a.z * 0.9 + 0.08 * sin(t * 0.23 + k * 3.0);
        let y = 0.5 + 0.62 * sin(t * (0.07 + 0.05 * hash2(vec2f(k, 2.0))) + k * 2.1);
        let r = 0.07 + 0.09 * hash2(vec2f(k, 3.0));
        let d = q - vec2f(x, y);
        f += r * r / (dot(d, d) + 0.0015);
    }
    let body = smoothstep(0.80, 1.25, f);
    let inside = ramp(0.45 + 0.5 * smoothstep(1.0, 4.5, f) + 0.12 * (0.5 - p.y));
    let room = mix(e.colors[0].rgb, e.colors[1].rgb, 0.65 * p.y + 0.25 * smoothstep(0.2, 1.0, f));
    return mix(room, inside, body);
}

fn silk(p: vec2f, t: f32) -> vec3f {
    let q = vec2f(p.x * e.a.z, p.y) * 1.25;
    let w = vec2f(fbm(q + vec2f(t * 0.05, 0.0)), fbm(q + vec2f(4.1, t * 0.06)));
    let f = fbm(q + w * 1.9 + vec2f(-t * 0.03, t * 0.04));
    let fold = 0.5 + 0.5 * sin((f * 2.2 + w.x * 1.3 + p.y * 0.6) * 6.283 + t * 0.12);
    let c = ramp(0.12 + fold * 0.62 + (f - 0.5) * 0.5);
    return c * (0.78 + 0.34 * fold);
}

@vertex
fn vs_full(@builtin(vertex_index) i: u32) -> @builtin(position) vec4f {
    return vec4f(vec2f(f32((i << 1u) & 2u), f32(i & 2u)) * 2.0 - 1.0, 0.0, 1.0);
}

const SIZE = vec2f(640.0, 360.0);

@fragment
fn fs_effect(@builtin(position) pos: vec4f) -> @location(0) vec4f {
    let p = pos.xy / SIZE;
    let t = e.a.x + 40.0;
    var c: vec3f;
    switch u32(e.a.y) {
        case 0u: { c = aurora(p, t); }
        case 1u: { c = mesh(p, t); }
        case 2u: { c = lava(p, t); }
        default: { c = silk(p, t); }
    }
    return vec4f(c, 1.0);
}

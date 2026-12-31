// What a seed world shows beyond its document: its sky, the surface of its
// sea, the light around its lamps and what drifts in its air. One material
// draws all four, each by its own pair of entry points; `Dress` in
// `material.rs` is its uniform.
//
// Colours are light, 1 where a white wall in full light is.

import bevy_pbr::render::mesh_view_bindings::{view, globals, lights};
import bevy_pbr::render::mesh_functions::get_world_from_local;
import bevy_pbr::render::shadows::fetch_directional_shadow;
import bevy_pbr::render::view_transformations::position_world_to_view;
@if(TONEMAP_IN_SHADER) import bevy_core_pipeline::tonemapping::tone_mapping;

struct Dress {
    // The sky overhead; w, how fast the air hides things, per metre.
    top: vec4<f32>,
    // The sky at the horizon; w, 1 by day and 0 by night.
    low: vec4<f32>,
    // The sun's colour; w, the stars.
    sun: vec4<f32>,
    // Towards the sun; w, the clouds.
    sun_at: vec4<f32>,
    // The light that casts shadows; w, the aurora.
    key: vec4<f32>,
    // Towards it; w, how much a lamp shows beside it.
    key_at: vec4<f32>,
    // The sky's light.
    sky: vec4<f32>,
    // The sea's colour; w, what it is: 1 water, 2 ice, 3 lava, 4 cloud.
    sea: vec4<f32>,
    // What drifts in the air; w, its kind, in the settings' order.
    air: vec4<f32>,
    // The moons' colour.
    moon: vec4<f32>,
    // Towards each moon; w, its half-width in radians, 0 for none.
    moons: array<vec4<f32>, 3>,
    // The lamps nearest the eye: where, and how far each reaches.
    lamps: array<vec4<f32>, 8>,
    lamp_colors: array<vec4<f32>, 8>,
}

@group(constants::MATERIAL_BIND_GROUP) @binding(0) var<uniform> dress: Dress;

// ---------------------------------------------------------------------------
// Noise
// ---------------------------------------------------------------------------

fn hash(at: vec2<f32>) -> f32 {
    var p = fract(at * vec2(123.34, 456.21));
    p += dot(p, p + 45.32);
    return fract(p.x * p.y);
}

fn noise(p: vec2<f32>) -> f32 {
    let i = floor(p);
    var f = fract(p);
    f = f * f * (3.0 - 2.0 * f);
    return mix(
        mix(hash(i), hash(i + vec2(1.0, 0.0)), f.x),
        mix(hash(i + vec2(0.0, 1.0)), hash(i + vec2(1.0, 1.0)), f.x),
        f.y,
    );
}

fn billow(at: vec2<f32>) -> f32 {
    var p = at;
    var a = 0.5;
    var s = 0.0;
    for (var i = 0; i < 4; i++) {
        s += a * noise(p);
        p = p * 2.03 + vec2(11.3, 7.7);
        a *= 0.5;
    }
    return s;
}

// ---------------------------------------------------------------------------
// The air
// ---------------------------------------------------------------------------

/// The sky towards `d`, with nothing in it.
fn open_sky(d: vec3<f32>) -> vec3<f32> {
    let y = max(d.y, 0.0);
    var c = mix(dress.low.rgb, dress.top.rgb, 1.0 - pow(1.0 - min(y * 1.15, 1.0), 2.6));
    let s = max(dot(d, dress.sun_at.xyz), 0.0);
    c += dress.sun.rgb * (pow(s, 6.0) * 0.16 + pow(s, 40.0) * 0.35) * dress.low.w;
    return c;
}

/// How much the air hides of something `far` away.
fn hidden(far: f32) -> f32 {
    return 1.0 - exp(-far * dress.top.w);
}

fn haze(c: vec3<f32>, at: vec3<f32>) -> vec3<f32> {
    let v = at - view.world_position;
    let far = length(v);
    let d = v / max(far, 0.001);
    let behind = open_sky(normalize(vec3(d.x, max(d.y, 0.0) * 0.6 + 0.015, d.z)));
    return mix(c, behind, hidden(far));
}

/// The colour as the screen takes it.
fn shown(c: vec3<f32>, a: f32) -> vec4<f32> {
    var out = vec4(max(c, vec3(0.0)), a);
    @if(TONEMAP_IN_SHADER)
    out = tone_mapping(out, view.color_grading);
    return out;
}

fn eye_ray(ndc: vec2<f32>) -> vec3<f32> {
    let p = view.world_from_clip * vec4(ndc, 1.0, 1.0);
    return normalize(p.xyz / p.w - view.world_position);
}

// ---------------------------------------------------------------------------
// The sky: one triangle behind everything
// ---------------------------------------------------------------------------

struct SkyOut {
    @builtin(position) position: vec4<f32>,
    @location(0) ndc: vec2<f32>,
}

@vertex
fn sky_vertex(@location(0) position: vec3<f32>) -> SkyOut {
    var out: SkyOut;
    // Depth 0 is as far as it goes.
    out.position = vec4(position.xy, 0.0, 1.0);
    out.ndc = position.xy;
    return out;
}

@fragment
fn sky_fragment(in: SkyOut) -> @location(0) vec4<f32> {
    let t = globals.time;
    let d = eye_ray(in.ndc);
    var c = open_sky(d);
    let up = smoothstep(-0.02, 0.12, d.y);
    let stars = dress.sun.w;
    if stars > 0.0 && d.y > -0.02 {
        let q = d * 140.0;
        let i = floor(q);
        let f = fract(q) - 0.5;
        let h = fract(sin(dot(i, vec3(127.1, 311.7, 74.7))) * 43758.5453);
        if h > 1.0 - 0.055 * stars {
            let off = vec3(fract(h * 913.0), fract(h * 517.0), fract(h * 271.0)) - 0.5;
            let r = length(f - off * 0.5);
            c += vec3(0.9, 0.95, 1.0) * (1.0 - smoothstep(0.0, 0.16, r)) * (0.4 + 0.6 * fract(h * 77.0))
                * (0.75 + 0.25 * sin(t * 2.0 + h * 900.0)) * up;
        }
    }
    let aurora = dress.key.w;
    if aurora > 0.0 && d.y > 0.02 {
        let p = d.xz / (d.y + 0.25);
        var w = 0.0;
        for (var i = 0; i < 3; i++) {
            let k = f32(i);
            let n = billow(p * vec2(1.1, 0.9) + vec2(k * 3.1, t * 0.02 + k));
            let band = 1.0 - abs(sin(p.x * 1.3 + p.y * 0.6 + n * 5.0 + k * 2.0 + t * 0.03));
            w += pow(band, 5.0) * (0.6 + 0.4 * sin(p.x * 22.0 + n * 9.0 + t * 0.4));
        }
        let e = smoothstep(0.04, 0.22, d.y) * (1.0 - smoothstep(0.55, 0.95, d.y));
        c += mix(vec3(0.10, 0.95, 0.55), vec3(0.55, 0.25, 0.95), smoothstep(0.15, 0.65, d.y)) * w * e * aurora * 0.42;
    }
    for (var i = 0; i < 3; i++) {
        let R = dress.moons[i].w;
        if R <= 0.0 { continue; }
        let m = dress.moons[i].xyz;
        if dot(d, m) <= 0.0 { continue; }
        let r = normalize(cross(vec3(0.0, 1.0, 0.0), m));
        let u = cross(m, r);
        let p = vec2(dot(d, r), dot(d, u)) / R;
        let l = length(p);
        let inside = 1.0 - smoothstep(0.96, 1.0, l);
        let n = vec3(p, sqrt(max(1.0 - l * l, 0.0)));
        let lit = smoothstep(-0.15, 0.5, dot(n, normalize(vec3(0.6, 0.35, 0.7))));
        let face = 0.78 + 0.35 * (billow(p * 3.0 + f32(i) * 7.0) - 0.4);
        c = mix(c, mix(c * 0.6, dress.moon.rgb * face * 1.25, lit), inside * up);
        c += dress.moon.rgb * 0.10 * exp(-max(l - 1.0, 0.0) * 2.2) * (1.0 - inside) * up;
    }
    let clouds = dress.sun_at.w;
    var cover = 0.0;
    let s = max(dot(d, dress.sun_at.xyz), 0.0);
    if clouds > 0.0 && d.y > 0.0 {
        var p = d.xz / (d.y + 0.12) * 1.15;
        p += t * vec2(0.006, 0.003);
        let fold = billow(p * 0.7);
        let n = billow(p + fold * 0.6);
        let k = 1.0 - clouds * 0.62;
        cover = smoothstep(k - 0.12, k + 0.20, n) * smoothstep(0.0, 0.16, d.y);
        let under = billow(p + dress.sun_at.xz * 0.18 + 0.3 * fold);
        var cloud = mix(
            dress.low.rgb * 0.92 + dress.top.rgb * 0.12,
            dress.low.rgb * 0.5 + dress.sun.rgb * 0.45 * (0.25 + 0.75 * dress.low.w) + dress.sky.rgb * 0.4,
            clamp(0.55 + (n - under) * 2.4, 0.0, 1.0),
        );
        cloud += dress.sun.rgb * pow(s, 10.0) * 0.35 * dress.low.w;
        c = mix(c, cloud, cover * 0.88);
    }
    c += dress.sun.rgb * smoothstep(0.9994, 0.9998, s) * 6.0 * (1.0 - cover * 0.85) * dress.low.w;
    return shown(c, 1.0);
}

// ---------------------------------------------------------------------------
// The sea: its surface, each corner carrying how deep it is
// ---------------------------------------------------------------------------

struct SeaOut {
    @builtin(position) position: vec4<f32>,
    @location(0) at: vec3<f32>,
    @location(1) depth: f32,
}

@vertex
fn sea_vertex(
    @builtin(instance_index) instance: u32,
    @location(0) position: vec3<f32>,
    @location(1) uv: vec2<f32>,
) -> SeaOut {
    var out: SeaOut;
    let at = get_world_from_local(instance) * vec4(position, 1.0);
    out.at = at.xyz;
    out.depth = uv.x;
    out.position = view.clip_from_world * at;
    return out;
}

fn swell(q: vec2<f32>) -> f32 {
    let t = globals.time * 0.6;
    return noise(q * 0.55 + t * vec2(0.5, 0.2)) * 0.9 + noise(q * 1.4 - t * vec2(0.3, 0.6)) * 0.42
        + noise(q * 3.3 + t * vec2(0.7, -0.4)) * 0.17 + noise(q * 7.1 - t * vec2(0.4, 0.9)) * 0.07;
}

fn ripple(p: vec2<f32>, k: f32) -> vec3<f32> {
    let a = swell(p);
    return normalize(vec3((a - swell(p + vec2(0.12, 0.0))) * k, 1.0, (a - swell(p + vec2(0.0, 0.12))) * k));
}

/// How much of the key light reaches a point on the sea.
fn sunlit(at: vec3<f32>, frag: vec4<f32>) -> f32 {
    if lights.n_directional_lights == 0u { return 1.0; }
    let view_z = position_world_to_view(at).z;
    return fetch_directional_shadow(0u, vec4(at, 1.0), vec3(0.0, 1.0, 0.0), view_z, frag.xy);
}

@fragment
fn sea_fragment(in: SeaOut) -> @location(0) vec4<f32> {
    let t = globals.time;
    let at = in.at;
    let depth = in.depth;
    let color = dress.sea.rgb;
    let kind = i32(dress.sea.w + 0.5);
    let key = dress.key.rgb;
    let key_at = dress.key_at.xyz;
    let sky = dress.sky.rgb;
    let v = normalize(at - view.world_position);
    let far = length(at - view.world_position);
    var c = vec3(0.0);
    var a = 1.0;
    if kind == 3 {
        let p = at.xz * 0.09;
        let s = t * 0.04;
        let n = billow(p + s + billow(p * 2.0 - s) * 0.9);
        let crust = smoothstep(0.36, 0.50, n);
        let hot = color * 1.35 + vec3(0.16, 0.03, 0.0);
        c = mix(hot * (0.55 + 0.9 * (1.0 - smoothstep(0.2, 0.42, n))), color * 0.045 + 0.010, crust);
        c += hot * 0.5 * (1.0 - smoothstep(0.0, 0.5, depth));
    } else if kind == 4 {
        let p = at.xz * 0.028;
        let s = t * 0.012;
        let fold = billow(p * 1.7 - s) * 0.8;
        let n = billow(p + s + fold);
        let m = billow(p + key_at.xz * 0.35 + s + fold);
        let base = mix(color, dress.low.rgb, 0.25);
        c = base * (sky * 1.2 + key * (0.35 + clamp((n - m) * 2.2 + 0.35, 0.0, 1.0) * 0.55));
        a = smoothstep(-0.4, 3.2 + 2.0 * n, depth);
    } else {
        let ice = kind == 2;
        var n = ripple(at.xz, mix(0.22, 0.85, exp(-far * 0.012)));
        if ice {
            n = normalize(vec3((noise(at.xz * 0.7) - 0.5) * 0.05, 1.0, (noise(at.zx * 0.7) - 0.5) * 0.05));
        }
        let glance = pow(1.0 - max(dot(-v, n), 0.0), 5.0) * 0.93 + 0.04;
        var r = reflect(v, n);
        r.y = abs(r.y);
        let lit = sunlit(at, in.position);
        var body = color * (sky * 1.15 + key * max(key_at.y, 0.12) * 0.75 * (0.4 + 0.6 * lit));
        let clear = exp(-max(depth, 0.0) * select(0.42, 0.25, ice));
        if ice {
            let cracks = (1.0 - smoothstep(0.0, 0.035, abs(noise(at.xz * 0.16 + noise(at.xz * 0.5) * 0.5) - 0.5))) * 0.5
                + (1.0 - smoothstep(0.0, 0.03, abs(noise(at.xz * 0.45 + 9.0) - 0.5))) * 0.25;
            body = mix(body * 1.25, sky + key * 0.35, 0.16 + cracks * 0.5 + 0.18 * noise(at.xz * 0.3));
        }
        c = mix(body, open_sky(r), glance * select(1.0, 0.55, ice));
        a = select(mix(0.93, 0.35, clear) + glance * 0.5, 1.0, ice);
        c += key * pow(max(dot(r, key_at), 0.0), select(260.0, 90.0, ice)) * select(3.2, 0.6, ice) * lit;
        for (var i = 0; i < 8; i++) {
            let lamp = dress.lamps[i];
            if lamp.w <= 0.0 { continue; }
            let to = lamp.xyz - at;
            let glint = pow(
                max(dot(normalize(vec3(r.x, r.y * 0.45, r.z)), normalize(vec3(to.x, to.y * 0.45, to.z))), 0.0),
                select(70.0, 40.0, ice),
            );
            c += dress.lamp_colors[i].rgb * glint * 2.2 * lamp.w / (lamp.w + length(to));
        }
        if !ice {
            let line = 1.0 - smoothstep(
                0.0, 0.30,
                depth + 0.22 * (noise(at.xz * 1.7 + t * 0.35) - 0.45) + 0.06 * sin(t * 0.9 + depth * 14.0),
            );
            c = mix(c, (sky + key * 0.7) * 0.8, line * 0.5);
            a = max(a, line * 0.6);
        }
        a = min(a, 1.0) * smoothstep(-0.25, 0.05, depth);
    }
    return shown(haze(c, at), a);
}

// ---------------------------------------------------------------------------
// The light around a lamp, and what drifts in the air: squares that face the
// eye
// ---------------------------------------------------------------------------

struct DotOut {
    @builtin(position) position: vec4<f32>,
    // Across the square, -1 to 1.
    @location(0) across: vec2<f32>,
    @location(1) color: vec4<f32>,
    // Which of them it is, 0 to 1.
    @location(2) @interpolate(flat) which: f32,
}

/// A square's corner, `half` metres from `at` across the way one looks, and
/// never thinner than a pixel.
fn facing(at: vec3<f32>, across: vec2<f32>, half: vec2<f32>) -> vec4<f32> {
    let seen = view.view_from_world * vec4(at, 1.0);
    let pixel = -seen.z / (view.clip_from_view[1][1] * view.viewport.w * 0.5);
    return view.clip_from_view * vec4(seen.xy + across * max(half, vec2(pixel * 0.75)), seen.z, 1.0);
}

@vertex
fn halo_vertex(
    @builtin(instance_index) instance: u32,
    @location(0) position: vec3<f32>,
    @location(1) uv: vec2<f32>,
    @location(2) size: vec2<f32>,
    @location(3) color: vec4<f32>,
) -> DotOut {
    var out: DotOut;
    let at = (get_world_from_local(instance) * vec4(position, 1.0)).xyz;
    out.position = facing(at, uv, vec2(size.x));
    out.across = uv;
    out.which = size.y;
    let far = length(at - view.world_position);
    let flicker = 0.9 + 0.1 * sin(globals.time * 7.0 + size.y * 60.0) * sin(globals.time * 3.1 + size.y * 17.0);
    out.color = vec4(color.rgb * flicker * dress.key_at.w, (1.0 - hidden(far)) * smoothstep(0.4, 2.2, far));
    return out;
}

@fragment
fn halo_fragment(in: DotOut) -> @location(0) vec4<f32> {
    let r = dot(in.across, in.across);
    if r > 1.0 { discard; }
    let c = pow(in.color.rgb, vec3(0.75)) * pow(1.0 - r, 2.4) * in.color.a * 0.42;
    // Light is added: it hides nothing.
    return vec4(c, 0.0);
}

fn chance(n: f32) -> f32 {
    return fract(sin(n * 12.9898) * 43758.5453);
}

@vertex
fn air_vertex(
    @location(0) position: vec3<f32>,
    @location(1) uv: vec2<f32>,
) -> DotOut {
    var out: DotOut;
    let kind = i32(dress.air.w + 0.5);
    let i = position.x;
    let t = globals.time;
    let k = chance(i + 0.7);
    let room = vec3(44.0, select(26.0, 9.0, kind == 5), 44.0);
    var p = vec3(chance(i + 0.1), chance(i + 0.2), chance(i + 0.3)) * room;
    var s = 0.05;
    if kind == 1 { // snow
        p.y -= t * (1.1 + k * 0.8);
        p.x += sin(t * 0.7 + i) * 0.6;
        s = 0.035 + 0.025 * k;
    } else if kind == 2 { // rain
        p.y -= t * (17.0 + 5.0 * k);
        p.x += t * 1.2;
        s = 0.022;
    } else if kind == 3 { // embers
        p.y += t * (0.6 + k);
        p.x += sin(t * 0.9 + i) * 0.8;
        p.z += cos(t * 0.7 + i * 1.3) * 0.8;
        s = 0.025 + 0.02 * k;
    } else if kind == 4 { // dust
        p.x += t * 0.35;
        p.z += sin(t * 0.4 + i);
        p.y += sin(t * 0.5 + i * 2.0) * 0.7;
        s = 0.022 + 0.015 * k;
    } else if kind == 5 { // fireflies
        p += vec3(sin(t * 0.6 + i), sin(t * 0.9 + i * 1.7) * 0.6, cos(t * 0.5 + i * 0.7)) * 1.4;
        s = 0.045;
    } else if kind == 6 { // petals
        p.y -= t * (0.55 + k * 0.4);
        p.x += sin(t + i) * 0.9 + t * 0.3;
        p.z += cos(t * 0.8 + i) * 0.9 + t * 0.3;
        s = 0.05 + 0.025 * k;
    } else { // bubbles
        p.y += t * (0.5 + 0.4 * k);
        p.x += sin(t + i) * 0.3;
        s = 0.04 + 0.05 * k;
    }
    let corner = view.world_position - room * vec3(0.5, select(0.4, 0.25, kind == 5), 0.5);
    p = p - floor((p - corner) / room) * room;
    let far = length(p - view.world_position);
    var a = (1.0 - smoothstep(12.0, 22.0, far)) * smoothstep(0.5, 1.6, far);
    if kind == 5 { a *= pow(0.5 + 0.5 * sin(t * 1.6 + i * 5.0), 3.0); }
    if kind == 3 { a *= 0.6 + 0.4 * sin(t * 5.0 + i * 3.0); }
    out.position = facing(p, uv, vec2(s, select(s, 0.28, kind == 2)));
    out.across = uv;
    out.which = k;
    out.color = vec4(dress.air.rgb, a);
    return out;
}

@fragment
fn air_fragment(in: DotOut) -> @location(0) vec4<f32> {
    let kind = i32(dress.air.w + 0.5);
    let p = in.across;
    let l = length(p);
    var a = 0.0;
    if kind == 2 {
        a = (1.0 - smoothstep(0.0, 1.0, abs(p.x))) * (1.0 - abs(p.y)) * 0.38;
    } else if kind == 6 {
        let turn = in.which * 6.0 + globals.time;
        let q = vec2(p.x * cos(turn) + p.y * sin(turn), p.y * 1.7);
        a = 1.0 - smoothstep(0.75, 1.0, length(q));
    } else if kind == 7 {
        a = (1.0 - smoothstep(0.9, 1.0, l)) * (0.12 + 0.7 * smoothstep(0.65, 0.95, l));
    } else {
        a = 1.0 - smoothstep(0.15, 1.0, l);
    }
    a *= in.color.a;
    if a < 0.01 { discard; }
    if kind == 3 || kind == 5 {
        return vec4(shown(in.color.rgb * 2.4, 1.0).rgb * a, 0.0);
    }
    // Every drawing here is of light times cover, so the two kinds blend
    // alike.
    let cover = a * 0.85;
    return vec4(shown(in.color.rgb * (dress.sky.rgb * 1.2 + dress.key.rgb * 0.55), 1.0).rgb * cover, cover);
}

// The game's SSAO and HBAO (fb_ao.rs), ported from the disassembly of systems/shaderprogramdb
// Dx11/WriteHalfResZ linearZ=1, Dx11/SSAO, Dx11/SeperableFilter size=9, Dx11/SSAO_DilateDraw,
// Dx11/DownsampleDepthHalfSingleSample, Dx11/HorizonBasedAO quality=1 vectorized=1,
// Dx11/HorizonBasedAO_PackAODepth, _BlurPS half_radius=4 and _CompositeTemporal.

import bevy_core_pipeline::fullscreen_vertex_shader::FullscreenVertexOutput;

struct AoParams {
    // Half-size target: width, height, 1 / width, 1 / height.
    res: vec4<f32>,
    // x: SsaoFade; y, z: SsaoMaxDistanceInner, Outer; w: the camera's near plane.
    fade_max_near: vec4<f32>,
    // x, y: the two rings' radii (g_ssaoRadius); z: height / width; w: the far plane.
    radius: vec4<f32>,
    unused: vec4<f32>,
    // The 4×4 rotation texture, unit vectors in xy.
    rotations: array<vec4<f32>, 16>,
    // Nine weights of the blur across.
    across: array<vec4<f32>, 3>,
    // Five (offset in texels, weight) taps of the blur down.
    down: array<vec4<f32>, 3>,
    // HBAO: focal length x, y and their inverses.
    focal: vec4<f32>,
    // x: g_stepCount; y: HbaoRadius; z: its inverse; w: its square.
    hbao_radius: vec4<f32>,
    // x: tan(HbaoAngleBias); y: HbaoAttenuation; z: HbaoContrast; w: g_MaxScreenFraction.
    hbao_shape: vec4<f32>,
    // x: g_Sharpness; y: HbaoPowerExponent.
    hbao_blur: vec4<f32>,
    // The 4×4 random texture: a direction's cosine and sine, a step jitter.
    random: array<vec4<f32>, 16>,
};

@group(0) @binding(0) var<uniform> params: AoParams;
@group(0) @binding(1) var depth: texture_depth_2d;
@group(0) @binding(2) var half_z: texture_2d<f32>;
@group(0) @binding(3) var source: texture_2d<f32>;
@group(0) @binding(4) var linear: sampler;
@group(0) @binding(5) var point: sampler;

// The farthest depth of the 2×2 full-size pixels under each half-size one, as view depth.
@fragment
fn write_half_z(in: FullscreenVertexOutput) -> @location(0) vec4<f32> {
    let p = vec2<i32>(in.position.xy) * 2;
    let size = vec2<i32>(textureDimensions(depth)) - 1;
    // Bevy's depth is reversed: the farthest is the smallest.
    var d = textureLoad(depth, min(p, size), 0);
    d = min(d, textureLoad(depth, min(p + vec2(1, 0), size), 0));
    d = min(d, textureLoad(depth, min(p + vec2(0, 1), size), 0));
    d = min(d, textureLoad(depth, min(p + vec2(1, 1), size), 0));
    let z = min(params.fade_max_near.w / max(d, 1e-12), params.radius.w);
    return vec4(z, 0.0, 0.0, 0.0);
}

// `ld` of a half-size depth; out of range reads 0, as D3D's does.
fn depth_at(p: vec2<f32>) -> f32 {
    let i = vec2<i32>(trunc(p));
    let size = vec2<i32>(textureDimensions(half_z));
    if any(i < vec2(0)) || any(i >= size) {
        return 0.0;
    }
    return textureLoad(half_z, i, 0).r;
}

const OFFSETS = array<vec2<f32>, 3>(vec2(0.0, 0.039062), vec2(0.05, 0.029687), vec2(0.015625, -0.007812));

@fragment
fn ssao(in: FullscreenVertexOutput) -> @location(0) vec4<f32> {
    let v0 = in.position.xy;
    let px = vec2<u32>(v0);
    let n = params.rotations[(px.y % 4u) * 4u + px.x % 4u].xy;
    let d = depth_at(v0);
    let near_scale = saturate(d);
    let max_distance = vec2(params.fade_max_near.y, params.fade_max_near.z) * near_scale;
    let radius = min(params.radius.xy * near_scale / d, vec2(1.5));
    let aspect = params.radius.z;
    var sums = vec2(0.0);
    for (var ring = 0; ring < 2; ring++) {
        let m = max_distance[ring];
        for (var s = 0; s < 3; s++) {
            let o = OFFSETS[s];
            let a = n.y * o.x + n.x * o.y;
            let b = -n.x * o.x + n.y * o.y;
            let off = radius[ring] * vec2(aspect * a, b) * params.res.xy;
            let diff = vec2(depth_at(v0 + off), depth_at(v0 - off)) - d;
            let r3 = saturate(diff * 25.0 + 0.5);
            let r2 = saturate((m + diff) / m);
            let r4 = r2.yx * (0.5 - r3.yx) + 0.5;
            let v = saturate(r2 * (r3 - r4) + r4);
            sums[ring] += v.x + v.y;
        }
    }
    return vec4(saturate(min(sums.x, sums.y) * (1.0 / 6.0) + 0.5));
}

@fragment
fn blur_h(in: FullscreenVertexOutput) -> @location(0) vec4<f32> {
    var sum = vec4(0.0);
    for (var i = 0; i < 9; i++) {
        let w = params.across[i / 4][i % 4];
        sum += textureSample(source, linear, in.uv + vec2(f32(i - 4) * params.res.z, 0.0)) * w;
    }
    return max(sum, vec4(0.0));
}

@fragment
fn blur_v(in: FullscreenVertexOutput) -> @location(0) vec4<f32> {
    var sum = vec4(0.0);
    for (var i = 0; i < 5; i++) {
        let t = params.down[i / 2];
        let tap = select(t.zw, t.xy, i % 2 == 0);
        sum += textureSample(source, linear, in.uv + vec2(0.0, tap.x * params.res.w)) * tap.y;
    }
    return max(sum, vec4(0.0));
}

// The frame times 1 + SsaoFade · (a³ − 1), `a` the least AO of the four half-size texels around.
@fragment
fn composite(in: FullscreenVertexOutput) -> @location(0) vec4<f32> {
    let g = textureGather(0, source, point, in.uv);
    let a = min(min(g.x, g.y), min(g.z, g.w));
    return vec4(params.fade_max_near.x * (saturate(a * a * a) - 1.0) + 1.0);
}

// Linear depth of the full-size pixel at twice this one's coordinates.
@fragment
fn write_half_z_single(in: FullscreenVertexOutput) -> @location(0) vec4<f32> {
    let p = min(vec2<i32>(in.position.xy) * 2, vec2<i32>(textureDimensions(depth)) - 1);
    let d = textureLoad(depth, p, 0);
    return vec4(min(params.fade_max_near.w / max(d, 1e-12), params.radius.w), 0.0, 0.0, 0.0);
}

// View-space position (x right, y up, z ahead) of a half-size uv, from the nearest depth texel.
fn eye(uv: vec2<f32>) -> vec3<f32> {
    let size = vec2<i32>(textureDimensions(half_z));
    let z = textureLoad(half_z, clamp(vec2<i32>(floor(uv * params.res.xy)), vec2(0), size - 1), 0).r;
    return vec3((uv * 2.0 - 1.0) * vec2(1.0, -1.0) * params.focal.zw * z, z);
}

fn min_diff(p: vec3<f32>, a: vec3<f32>, b: vec3<f32>) -> vec3<f32> {
    let v1 = a - p;
    let v2 = p - b;
    return select(v2, v1, dot(v1, v1) < dot(v2, v2));
}

fn tan_to_sin(t: f32) -> f32 {
    return t / sqrt(1.0 + t * t);
}

fn snap(uv: vec2<f32>) -> vec2<f32> {
    return round(uv * params.res.xy) * params.res.zw;
}

// One direction's horizon occlusion, stepping `steps` times from a jittered start.
fn horizon(uv0: vec2<f32>, delta: vec2<f32>, p: vec3<f32>, steps: f32, jitter: f32, dpdu: vec3<f32>, dpdv: vec3<f32>) -> f32 {
    let step_uv = snap(delta);
    var uv = uv0 + snap(jitter * delta);
    let t = step_uv.x * dpdu + step_uv.y * dpdv;
    var tan_h = -t.z / length(t.xy) + params.hbao_shape.x;
    var sin_h = tan_to_sin(tan_h);
    var ao = 0.0;
    for (var j = 0.0; j < steps; j += 1.0) {
        uv += step_uv;
        let s = eye(uv);
        let tan_s = (p.z - s.z) / length(s.xy - p.xy);
        let d2 = dot(s - p, s - p);
        if d2 < params.hbao_radius.w && tan_s > tan_h {
            let sin_s = tan_to_sin(tan_s);
            ao += (1.0 - params.hbao_shape.y * d2 * params.hbao_radius.z * params.hbao_radius.z) * (sin_s - sin_h);
            tan_h = tan_s;
            sin_h = sin_s;
        }
    }
    return ao;
}

@fragment
fn hbao(in: FullscreenVertexOutput) -> @location(0) vec4<f32> {
    let uv = in.position.xy * params.res.zw;
    let p = eye(uv);
    // The radius on screen, in half-size pixels.
    let radius_px = params.focal.x * params.hbao_radius.y * 0.5 / p.z * params.res.x;
    if radius_px < 1.0 {
        return vec4(1.0, saturate(p.z), 0.0, 0.0);
    }
    let px = vec2<u32>(in.position.xy) & vec2(3u);
    let rnd = params.random[px.y * 4u + px.x].xyz;
    var steps = min(radius_px, params.hbao_radius.x);
    var step_px = radius_px / (steps + 1.0);
    let max_px = params.res.x * params.hbao_shape.w;
    if max_px / step_px < steps {
        steps = max(floor(max_px / step_px + rnd.z), 1.0);
        step_px = max_px / steps;
    }
    let step_uv = step_px * params.res.zw;
    let dpdu = min_diff(p, eye(uv + vec2(params.res.z, 0.0)), eye(uv - vec2(params.res.z, 0.0)));
    let dpdv = min_diff(p, eye(uv + vec2(0.0, params.res.w)), eye(uv - vec2(0.0, params.res.w))) * (params.res.z * params.res.y);
    var ao = 0.0;
    for (var d = 0; d < 6; d++) {
        let a = f32(d) * 1.0471976;
        let dir = vec2(cos(a) * rnd.x - sin(a) * rnd.y, sin(a) * rnd.x + cos(a) * rnd.y);
        ao += horizon(uv, dir * step_uv, p, steps, rnd.z, dpdu, dpdv);
    }
    return vec4(1.0 - ao * params.hbao_shape.z / 6.0, saturate(p.z), 0.0, 0.0);
}

// Full-size (AO, blur depth): the half-size AO under the pixel, and the linear depth times the
// sharpness (four times it within 2 m, ramping down to once by 3 m).
@fragment
fn pack_ao_depth(in: FullscreenVertexOutput) -> @location(0) vec4<f32> {
    let px = vec2<i32>(in.position.xy);
    let half_size = vec2<i32>(textureDimensions(source)) - 1;
    let ao = textureLoad(source, min(px / 2, half_size), 0).r;
    let z = min(params.fade_max_near.w / max(textureLoad(depth, px, 0), 1e-12), params.radius.w);
    let s = params.hbao_blur.x;
    return vec4(ao, z * (s * 4.0 - 3.0 * s * saturate(z - 2.0)), 0.0, 0.0);
}

// The bilateral blur along one axis: nine taps a side (eight texels, the outer four in bilinear
// pairs), Gaussian weights exp(−r² / 40.5) times exp(−Δdepth²).
fn bilateral(uv: vec2<f32>, axis: vec2<f32>) -> f32 {
    let c = textureSampleLevel(source, point, uv, 0.0).xy;
    var sum = c.x;
    var total = 1.0;
    for (var side = -1.0; side <= 1.0; side += 2.0) {
        for (var r = 1; r <= 4; r++) {
            let t = textureSampleLevel(source, point, uv + axis * side * f32(r), 0.0).xy;
            let w = exp(-f32(r * r) / 40.5 - (c.y - t.y) * (c.y - t.y));
            sum += w * t.x;
            total += w;
        }
        for (var k = 0; k < 2; k++) {
            let r = 5.0 + 2.0 * f32(k);
            let t = textureSampleLevel(source, linear, uv + axis * side * (r + 0.5), 0.0).xy;
            let w = exp(-r * r / 40.5 - (c.y - t.y) * (c.y - t.y));
            sum += w * t.x;
            total += w;
        }
    }
    return sum / total;
}

@fragment
fn bilateral_h(in: FullscreenVertexOutput) -> @location(0) vec4<f32> {
    let full = vec2<f32>(textureDimensions(source));
    let c = textureSampleLevel(source, point, in.uv, 0.0).y;
    return vec4(bilateral(in.uv, vec2(1.0 / full.x, 0.0)), c, 0.0, 0.0);
}

// The vertical blur, the power, and the frame times the AO.
@fragment
fn hbao_composite(in: FullscreenVertexOutput) -> @location(0) vec4<f32> {
    let full = vec2<f32>(textureDimensions(source));
    let ao = saturate(bilateral(in.uv, vec2(0.0, 1.0 / full.y)));
    return vec4(pow(ao, params.hbao_blur.y));
}

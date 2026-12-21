// Terrain decals into the decal targets, as the game's RoadData decal shaders write its G-buffer
// (decals.rs): RT0 the normal encoded n · 0.5 + 0.5, RT1 the albedo's square root, both
// premultiplied by the opacity.

struct DecalView {
    clip_from_world: mat4x4<f32>,
    // Heightfield: game-space x, z of sample (0, 0), cell size, samples per side.
    grid: vec4<f32>,
    unused: vec4<f32>,
};

struct DecalParams {
    // xy: diffuse uv scale; zw: second diffuse uv scale.
    scales: vec4<f32>,
    // xy: normal map uv scale; z: mode (0 alpha, 1 alpha + overlay, 2 mask lerp, 3 mask darken,
    // 4 channel-weighted darkening, 5 constant opacity, 6 mesh decal); w: 1 with a normal map.
    mode: vec4<f32>,
    // rgb: overlay colour; w: constant opacity.
    overlay: vec4<f32>,
};

@group(0) @binding(0) var<uniform> view: DecalView;
@group(0) @binding(1) var heights: texture_2d<f32>;
@group(1) @binding(0) var<uniform> params: DecalParams;
@group(1) @binding(1) var albedo_a: texture_2d<f32>;
@group(1) @binding(2) var albedo_b: texture_2d<f32>;
@group(1) @binding(3) var mask: texture_2d<f32>;
@group(1) @binding(4) var normal_map: texture_2d<f32>;
@group(1) @binding(5) var tiling: sampler;

struct VertexOut {
    @builtin(position) position: vec4<f32>,
    // Game-space xz.
    @location(0) ground: vec2<f32>,
    @location(1) uv: vec2<f32>,
    // The vertex's four halves the surface shader weighs opacity and masks with.
    @location(2) fade: vec4<f32>,
    // Bevy space; mesh decals only.
    @location(3) normal: vec3<f32>,
};

@vertex
fn vertex(@location(0) position: vec3<f32>, @location(1) uv: vec2<f32>, @location(2) fade: vec4<f32>, @location(3) normal: vec3<f32>) -> VertexOut {
    var out: VertexOut;
    out.position = view.clip_from_world * vec4(position, 1.0);
    out.ground = -position.xz;
    out.uv = uv;
    out.fade = fade;
    out.normal = normal;
    return out;
}

fn height_at(cell: vec2<f32>) -> f32 {
    let n = i32(view.grid.w);
    let c = clamp(vec2<i32>(cell), vec2(0), vec2(n - 1));
    return textureLoad(heights, c, 0).r;
}

// Bilinear height at a game-space point.
fn height(p: vec2<f32>) -> f32 {
    let t = (p - view.grid.xy) / view.grid.z;
    let i = floor(t);
    let f = t - i;
    let a = mix(height_at(i), height_at(i + vec2(1.0, 0.0)), f.x);
    let b = mix(height_at(i + vec2(0.0, 1.0)), height_at(i + vec2(1.0, 1.0)), f.x);
    return mix(a, b, f.y);
}

struct DecalOut {
    @location(0) normal: vec4<f32>,
    @location(1) albedo: vec4<f32>,
};

@fragment
fn fragment(in: VertexOut) -> DecalOut {
    let mode = u32(params.mode.z);
    var out: DecalOut;
    if mode == 6u {
        // A mesh decal (`props_decal`): its own normal, opacity the diffuse alpha × `Opacity`.
        let a = textureSample(albedo_a, tiling, in.uv);
        let alpha = a.w * params.overlay.w;
        out.normal = vec4((normalize(in.normal) * 0.5 + 0.5) * alpha, alpha);
        out.albedo = vec4(sqrt(a.rgb) * alpha, alpha);
        return out;
    }

    // The heightfield's normal from central differences one sample apart (game space).
    let s = view.grid.z;
    let p = in.ground;
    let dx = height(p - vec2(s, 0.0)) - height(p + vec2(s, 0.0));
    let dz = height(p - vec2(0.0, s)) - height(p + vec2(0.0, s));
    var n = normalize(vec3(dx, 2.0 * s, dz));
    if params.mode.w > 0.5 {
        // Tangent frame along game +X; the bitangent is n × X.
        let t = textureSample(normal_map, tiling, in.uv * params.mode.xy).xy * 2.0 - 1.0;
        let b = vec3(0.0, n.z, -n.y);
        let z = sqrt(max(1.0 - dot(t, t), 0.0));
        n = normalize(vec3(t.x, 0.0, 0.0) + b * t.y + n * z);
    }

    var color: vec3<f32>;
    var alpha: f32;
    if mode == 2u || mode == 3u {
        let m = textureSample(mask, tiling, in.uv);
        let a = textureSample(albedo_a, tiling, in.uv * params.scales.xy).rgb;
        alpha = m.w * in.fade.w;
        if mode == 2u {
            let b = textureSample(albedo_b, tiling, in.uv * params.scales.zw).rgb;
            color = mix(a, b, m.z * in.fade.z);
        } else {
            color = a * (1.0 - m.x * in.fade.x);
        }
    } else {
        let a = textureSample(albedo_a, tiling, in.uv * params.scales.xy);
        color = a.rgb;
        if mode == 4u {
            alpha = dot(a.rgb, in.fade.xyz);
            color = vec3(0.0);
        } else if mode == 5u {
            alpha = a.w * params.overlay.w;
        } else {
            alpha = a.w * in.fade.x;
        }
        if mode == 1u {
            let k = params.overlay.rgb;
            let o = select(1.0 - 2.0 * (1.0 - color) * (1.0 - k), 2.0 * color * k, color < vec3(0.5));
            color = mix(color, o, 0.9);
        }
    }

    // Encoded in Bevy space (the game's turned half a turn about +Y).
    out.normal = vec4((vec3(-n.x, n.y, -n.z) * 0.5 + 0.5) * alpha, alpha);
    out.albedo = vec4(sqrt(color) * alpha, alpha);
    return out;
}

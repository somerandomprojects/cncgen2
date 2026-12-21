// The game's lake surface shader (water.rs), in Bevy space except where it samples by game-space
// position or direction (Bevy space is the game's turned half a turn about +Y).

import bevy_pbr::{
    render::{
        forward_io::VertexOutput,
        mesh_view_bindings::{globals, view},
        view_transformations::{depth_ndc_to_view_z, position_world_to_view},
    },
    prepass::utils::prepass_depth,
};
import cnc_assets::fb_lighting::FbLight;

struct WaterParams {
    color: vec4<f32>,
    reflection: vec4<f32>,
    // x fresnelExponent, y fresnelMult.
    fresnel: vec4<f32>,
};

@group(constants::MATERIAL_BIND_GROUP) @binding(0) var<uniform> params: WaterParams;
@group(constants::MATERIAL_BIND_GROUP) @binding(1) var<uniform> light: FbLight;
@group(constants::MATERIAL_BIND_GROUP) @binding(2) var normal_map: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(3) var normal_sampler: sampler;
@group(constants::MATERIAL_BIND_GROUP) @binding(4) var envmap: texture_cube<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(5) var envmap_sampler: sampler;

// The two wave layers: game-space xz over 56 and 64 m, turned 58.3°, scrolling at these rates.
const WAVE_SCALE: vec2<f32> = vec2(1.0 / 56.0, 1.0 / 64.0);
const WAVE_COS: f32 = 0.525322;
const WAVE_SIN: f32 = 0.850904;
const WAVE_SPEED: vec2<f32> = vec2(0.00125, 0.0005);
// The game reflects a 128² copy of the sky envmap.
const ENVMAP_SIZE: f32 = 128.0;

fn wave_uv(xz: vec2<f32>, scale: f32, speed: f32) -> vec2<f32> {
    let uv = vec2(xz.x * scale, xz.y * scale + 1.0);
    return vec2(WAVE_COS * uv.x - WAVE_SIN * uv.y, WAVE_SIN * uv.x + WAVE_COS * uv.y) + globals.time * speed;
}

// A tangent-space normal from the two-channel map, through the game's tangent frame: its vertex
// shader passes (−T, T × N, N) as the rows' columns.
fn wave_normal(uv: vec2<f32>, t: vec3<f32>, b: vec3<f32>, n: vec3<f32>) -> vec3<f32> {
    let xy = textureSample(normal_map, normal_sampler, uv).xy * 2.0 - 1.0;
    let z = sqrt(max(1.0 - dot(xy, xy), 0.0));
    return normalize(-t * xy.x + b * xy.y + n * z);
}

@fragment
fn fragment(in: VertexOutput) -> @location(0) vec4<f32> {
    let p = in.world_position.xyz;
    let game_xz = vec2(-p.x, -p.z);
    let n = normalize(in.world_normal);
    let t = in.world_tangent.xyz;
    let b = cross(t, n);

    // The sum of the two layers' normals, not renormalised.
    let normal = wave_normal(wave_uv(game_xz, WAVE_SCALE.x, WAVE_SPEED.x), t, b, n)
        + wave_normal(wave_uv(game_xz, WAVE_SCALE.y, WAVE_SPEED.y), t, b, n);
    let v = normalize(view.world_position - p);
    let r = 2.0 * dot(v, normal) * normal - v;
    let lod = log2(f32(textureDimensions(envmap).x) / ENVMAP_SIZE);
    let env = textureSampleLevel(envmap, envmap_sampler, vec3(-r.x, r.y, -r.z), lod).rgb * light.bottom_color.w;

    let hemi = mix(light.bottom_color.rgb, light.top_color.rgb, dot(normal, light.hemisphere_dir.xyz) * 0.5 + 0.5);
    let fresnel = min(pow(1.001 - dot(normal * 0.5, v), params.fresnel.x), 1.0);
    let body = params.color.rgb + fresnel * params.fresnel.y;
    let color = body * (hemi + fresnel * params.reflection.rgb) + env * fresnel * params.fresnel.y;

    // Fades in over the first 4/3 m of depth below the surface, along the view.
    let water_depth = -position_world_to_view(p).z;
    let ground_depth = -depth_ndc_to_view_z(prepass_depth(in.position, 0u));
    let alpha = saturate((ground_depth - water_depth) * 0.75);
    return vec4(color * alpha, alpha);
}

import bevy_pbr::render::{
    pbr_fragment::pbr_input_from_standard_material,
    pbr_functions::main_pass_post_lighting_processing,
    forward_io::{VertexOutput, FragmentOutput},
};
import cnc_assets::fb_lighting::{FbLight, debug_view, shade_diffuse, sun_shadow};

struct TerrainParams {
    // Game-space min x, min z, size x, size z of the colour and weight maps (game xz = -world xz).
    color_bounds: vec4<f32>,
    // Per layer, repeats per metre: x diffuse A and its normal, y diffuse B and its normal, z mask
    // (level shaderdb, each layer's sampling rates); w the mask's channel.
    tiling: array<vec4<f32>, 6>,
    // x: weight-map texels per side; y, z, w unused.
    map_texels: vec4<f32>,
};

@group(constants::MATERIAL_BIND_GROUP) @binding(100) var<uniform> params: TerrainParams;
@group(constants::MATERIAL_BIND_GROUP) @binding(101) var color_map: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(102) var map_sampler: sampler;
@group(constants::MATERIAL_BIND_GROUP) @binding(103) var opacity0: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(104) var opacity1: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(105) var tiling_sampler: sampler;
@group(constants::MATERIAL_BIND_GROUP) @binding(106) var layer0_a: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(107) var layer0_b: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(108) var layer0_mask: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(109) var layer0_normal_a: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(110) var layer0_normal_b: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(111) var layer1_a: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(112) var layer1_b: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(113) var layer1_mask: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(114) var layer1_normal_a: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(115) var layer1_normal_b: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(116) var layer2_a: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(117) var layer2_b: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(118) var layer2_mask: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(119) var layer2_normal_a: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(120) var layer2_normal_b: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(121) var layer3_a: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(122) var layer3_b: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(123) var layer3_mask: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(124) var layer3_normal_a: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(125) var layer3_normal_b: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(126) var layer4_a: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(127) var layer4_b: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(128) var layer4_mask: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(129) var layer4_normal_a: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(130) var layer4_normal_b: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(131) var layer5_a: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(132) var layer5_b: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(133) var layer5_mask: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(134) var layer5_normal_a: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(135) var layer5_normal_b: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(136) var<uniform> light: FbLight;
@group(constants::MATERIAL_BIND_GROUP) @binding(143) var decal_normal: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(144) var decal_albedo: texture_2d<f32>;

struct LayerSample {
    color: vec3<f32>,
    normal: vec3<f32>,
};

fn unpack_normal(n: texture_2d<f32>, uv: vec2<f32>) -> vec3<f32> {
    // DirectX-convention normal maps: flip green. Rebuild Z for two-channel formats.
    let t = textureSample(n, tiling_sampler, uv).xy * 2.0 - 1.0;
    let xy = vec2(t.x, -t.y);
    return vec3(xy, sqrt(max(1.0 - dot(xy, xy), 0.0)));
}

// A layer's two diffuse textures (and their normals) mixed linearly by its detail mask, as the
// game's G-buffer terrain shaders do (the level shaderdb's per-layer-combination shaders, e.g. the
// captured frames' DXBC d883cbbf).
fn layer_sample(
    a: texture_2d<f32>, b: texture_2d<f32>, mask: texture_2d<f32>,
    na: texture_2d<f32>, nb: texture_2d<f32>, p: vec2<f32>, tiling: vec4<f32>,
) -> LayerSample {
    let ca = textureSample(a, tiling_sampler, p * tiling.x).rgb;
    let cb = textureSample(b, tiling_sampler, p * tiling.y).rgb;
    let m = textureSample(mask, tiling_sampler, p * tiling.z)[u32(tiling.w)];
    var s: LayerSample;
    s.color = mix(ca, cb, m);
    s.normal = mix(unpack_normal(na, p * tiling.x), unpack_normal(nb, p * tiling.y), m);
    return s;
}

@fragment
fn fragment(in: VertexOutput, @builtin(front_facing) is_front: bool) -> FragmentOutput {
    var pbr_input = pbr_input_from_standard_material(in, is_front);
    // Layers tile and maps lie in game XZ, which is Bevy XZ turned half a turn.
    let p = -in.world_position.xz;
    let geo_n = normalize(in.world_normal);

    // Map texels sit on heightfield samples: texel centres at the grid's corners and edges.
    let n = params.map_texels.x;
    let uv = ((p - params.color_bounds.xy) / params.color_bounds.zw * (n - 1.0) + 0.5) / n;
    // Layer weights as the game's terrain shaders cascade their bilinearly sampled masks
    // (terrain.rs `cascade`): each layer covers those below by its opacity, layer 0 is opaque, and
    // a layer weighing at most 0.01 is left out, the rest not renormalised.
    let o0 = textureSample(opacity0, map_sampler, uv);
    let o1 = textureSample(opacity1, map_sampler, uv);
    var w1 = vec4(0.0);
    var w0 = vec4(0.0);
    var rest = 1.0;
    w1.y = o1.y * rest;
    rest *= 1.0 - o1.y;
    w1.x = o1.x * rest;
    rest *= 1.0 - o1.x;
    w0.w = o0.w * rest;
    rest *= 1.0 - o0.w;
    w0.z = o0.z * rest;
    rest *= 1.0 - o0.z;
    w0.y = o0.y * rest;
    rest *= 1.0 - o0.y;
    w0.x = rest;

    var albedo = vec3(0.0);
    var tn = vec3(0.0);
    if w0[0] > 0.01 {
        let s = layer_sample(layer0_a, layer0_b, layer0_mask, layer0_normal_a, layer0_normal_b, p, params.tiling[0]);
        albedo += s.color * w0[0];
        tn += s.normal * w0[0];
    }
    if w0[1] > 0.01 {
        let s = layer_sample(layer1_a, layer1_b, layer1_mask, layer1_normal_a, layer1_normal_b, p, params.tiling[1]);
        albedo += s.color * w0[1];
        tn += s.normal * w0[1];
    }
    if w0[2] > 0.01 {
        let s = layer_sample(layer2_a, layer2_b, layer2_mask, layer2_normal_a, layer2_normal_b, p, params.tiling[2]);
        albedo += s.color * w0[2];
        tn += s.normal * w0[2];
    }
    if w0[3] > 0.01 {
        let s = layer_sample(layer3_a, layer3_b, layer3_mask, layer3_normal_a, layer3_normal_b, p, params.tiling[3]);
        albedo += s.color * w0[3];
        tn += s.normal * w0[3];
    }
    if w1[0] > 0.01 {
        let s = layer_sample(layer4_a, layer4_b, layer4_mask, layer4_normal_a, layer4_normal_b, p, params.tiling[4]);
        albedo += s.color * w1[0];
        tn += s.normal * w1[0];
    }
    if w1[1] > 0.01 {
        let s = layer_sample(layer5_a, layer5_b, layer5_mask, layer5_normal_a, layer5_normal_b, p, params.tiling[5]);
        albedo += s.color * w1[1];
        tn += s.normal * w1[1];
    }
    tn = normalize(tn + vec3(0.0, 0.0, 1e-3));

    // Each layer is modulated by `globalColorMap` × 2.
    albedo *= textureSample(color_map, map_sampler, uv).rgb * 2.0;

    // World-space tangent frame along game X/Z (Bevy -X/-Z), matching the planar texture projection.
    let t = normalize(cross(geo_n, vec3(0.0, 0.0, -1.0)));
    let b = cross(t, geo_n);
    var normal = normalize(t * tn.x + b * tn.y + geo_n * tn.z);

    // Decals (decals.rs) blend over the G-buffer's encoded normal and gamma-2 albedo; the targets'
    // alpha is what is left of the terrain underneath.
    let texel = min(vec2<u32>(in.position.xy), textureDimensions(decal_albedo) - 1u);
    let dn = textureLoad(decal_normal, texel, 0);
    let da = textureLoad(decal_albedo, texel, 0);
    if da.a < 1.0 {
        let a = da.rgb + da.a * sqrt(albedo);
        albedo = a * a;
        normal = normalize((dn.rgb + dn.a * (normal * 0.5 + 0.5)) * 2.0 - 1.0);
    }

    pbr_input.N = normal;

    // Terrain G-buffer: no specular, material id 0.
    let shadow = sun_shadow(in.world_position, geo_n, in.position.xy);
    let color = debug_view(light, shade_diffuse(light, albedo, normal, shadow, pbr_input.diffuse_occlusion.x), albedo, normal);

    var out: FragmentOutput;
    out.color = main_pass_post_lighting_processing(pbr_input, vec4(color, 1.0));
    if light.debug.x > 0.0 {
        out.color = vec4(color, 1.0);
    }
    return out;
}

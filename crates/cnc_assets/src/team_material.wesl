import bevy_pbr::render::{
    pbr_fragment::pbr_input_from_standard_material,
    pbr_functions::{alpha_discard, main_pass_post_lighting_processing},
    forward_io::{VertexOutput, FragmentOutput},
};
import cnc_assets::fb_lighting::{FbLight, debug_view, gbuffer_normal, shade, sun_shadow};

struct TeamParams {
    team_color: vec4<f32>,
};

@group(constants::MATERIAL_BIND_GROUP) @binding(100) var<uniform> params: TeamParams;
// SSO: R specular intensity, G gloss, B wear (unused here).
@group(constants::MATERIAL_BIND_GROUP) @binding(101) var sso_texture: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(102) var sso_sampler: sampler;
// Age mask: B team-colour paint.
@group(constants::MATERIAL_BIND_GROUP) @binding(103) var age_texture: texture_2d<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(104) var age_sampler: sampler;
@group(constants::MATERIAL_BIND_GROUP) @binding(105) var<uniform> light: FbLight;
@group(constants::MATERIAL_BIND_GROUP) @binding(106) var envmap: texture_cube<f32>;
@group(constants::MATERIAL_BIND_GROUP) @binding(107) var envmap_sampler: sampler;

// The game's mesh G-buffer shaders (level shaderdb, e.g. the _Diffuse/_AgeMask/_SSO family) and
// its outdoor light pass.
@fragment
fn fragment(in: VertexOutput, @builtin(front_facing) is_front: bool) -> FragmentOutput {
    var pbr_input = pbr_input_from_standard_material(in, is_front);
    pbr_input.material.base_color = alpha_discard(
        pbr_input.material.flags,
        pbr_input.material.alpha_cutoff,
        pbr_input.material.base_color,
    );

    let sso = textureSample(sso_texture, sso_sampler, in.uv);
    let age = textureSample(age_texture, age_sampler, in.uv);

    // Team paint: an overlay of the team colour on the diffuse, weighted by the age mask.
    let diffuse = pbr_input.material.base_color.rgb;
    let albedo = mix(diffuse, 2.0 * diffuse * params.team_color.rgb, age.b);

    pbr_input.N = gbuffer_normal(pbr_input.N);
    let shadow = sun_shadow(in.world_position, in.world_normal, in.position.xy);
    let color = shade(
        light, envmap, envmap_sampler,
        albedo, sso.r, sso.g, true,
        pbr_input.N, in.world_position.xyz, shadow, pbr_input.diffuse_occlusion.x,
    );
    let shown = debug_view(light, color, albedo, pbr_input.N);

    var out: FragmentOutput;
    out.color = main_pass_post_lighting_processing(pbr_input, vec4(shown, pbr_input.material.base_color.a));
    if light.debug.x > 0.0 {
        out.color = vec4(shown, pbr_input.material.base_color.a);
    }
    return out;
}

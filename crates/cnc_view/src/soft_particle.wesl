// Particle quads: Bevy's unlit standard material, faded where the quad comes close to the scene
// behind it, as the game's particle pixel shaders do (level shaderdb, `texture_depthBufferTexture`:
// alpha × saturate((scene depth − particle depth) × fade)), so smoke has no hard line where it
// cuts into the ground.
import bevy_pbr::{
    render::{
        pbr_fragment::pbr_input_from_standard_material,
        pbr_functions::main_pass_post_lighting_processing,
        forward_io::{VertexOutput, FragmentOutput},
        view_transformations::depth_ndc_to_view_z,
    },
    prepass::utils::prepass_depth,
};

struct SoftParticle {
    // x: 1 / fade distance in metres (0: no fade); yzw unused.
    fade: vec4<f32>,
};

@group(constants::MATERIAL_BIND_GROUP) @binding(100) var<uniform> soft: SoftParticle;

@fragment
fn fragment(in: VertexOutput, @builtin(front_facing) is_front: bool) -> FragmentOutput {
    var pbr_input = pbr_input_from_standard_material(in, is_front);
    if soft.fade.x > 0.0 {
        // View z is negative in front of the camera: the scene sits further down than the quad.
        let scene = depth_ndc_to_view_z(prepass_depth(in.position, 0u));
        let quad = depth_ndc_to_view_z(in.position.z);
        // Alpha before the premultiply, so blended and additive particles fade alike.
        pbr_input.material.base_color.a *= saturate((quad - scene) * soft.fade.x);
    }
    var out: FragmentOutput;
    out.color = main_pass_post_lighting_processing(pbr_input, pbr_input.material.base_color);
    return out;
}

// The game's bloom passes (fb_bloom.rs): Dx11/Tex2d (a bilinear copy times a scale) and
// Dx11/SeperableFilter size=15 bilinear=1 (eight weighted bilinear taps along one axis).

import bevy_core_pipeline::fullscreen_vertex_shader::FullscreenVertexOutput;

struct BloomParams {
    // (offset in texels, weight) per tap, two taps per vector.
    taps: array<vec4<f32>, 4>,
    // xy: one texel along the blur's axis, in uv; z: the copy's scale.
    step: vec4<f32>,
};

@group(0) @binding(0) var source: texture_2d<f32>;
@group(0) @binding(1) var linear: sampler;
@group(0) @binding(2) var<uniform> params: BloomParams;

@fragment
fn copy(in: FullscreenVertexOutput) -> @location(0) vec4<f32> {
    return textureSample(source, linear, in.uv) * params.step.z;
}

fn texel_or_black(p: vec2<i32>) -> vec4<f32> {
    let size = vec2<i32>(textureDimensions(source));
    if any(p < vec2(0)) || any(p >= size) {
        return vec4(0.0);
    }
    return textureLoad(source, p, 0);
}

// A bilinear sample whose texels beyond the edges are black: the game's blur samples with
// D3D11_TEXTURE_ADDRESS_BORDER, so the bloom fades towards the frame's edges.
fn sample_border(uv: vec2<f32>) -> vec4<f32> {
    let p = uv * vec2<f32>(textureDimensions(source)) - 0.5;
    let i = vec2<i32>(floor(p));
    let f = p - floor(p);
    let top = mix(texel_or_black(i), texel_or_black(i + vec2(1, 0)), f.x);
    let bottom = mix(texel_or_black(i + vec2(0, 1)), texel_or_black(i + vec2(1, 1)), f.x);
    return mix(top, bottom, f.y);
}

@fragment
fn blur(in: FullscreenVertexOutput) -> @location(0) vec4<f32> {
    var sum = vec4(0.0);
    for (var i = 0; i < 4; i++) {
        let t = params.taps[i];
        sum += sample_border(in.uv + params.step.xy * t.x) * t.y;
        sum += sample_border(in.uv + params.step.xy * t.z) * t.w;
    }
    return max(sum, vec4(0.0));
}

// The game's auto-exposure and tonemap (systems/shaderprogramdb: Dx11/Tex2dGrayscaleLog,
// Dx11/DownsampleHalfGrayscaleLog, Dx11/Tonemap; exposure update in CnC.exe, see fb_post.rs).

import bevy_core_pipeline::fullscreen_vertex_shader::FullscreenVertexOutput;

struct FbPost {
    // x: TonemapMethod, y: MiddleGray, z: MinExposure, w: MaxExposure.
    exposure: vec4<f32>,
    // x: ExposureAdjustTime, y: frame time, z: a fixed exposure (0 adapts); w unused.
    adapt: vec4<f32>,
    // xy: vignette Scale, z: Exponent, w: Opacity (0 = off).
    vignette: vec4<f32>,
    // rgb: vignette Color.
    vignette_color: vec4<f32>,
    // Brightness LUT (fb_post.rs): x: added offset, y: exponent, z: scale.
    brightness: vec4<f32>,
    // rgb: BloomScale.
    bloom_scale: vec4<f32>,
    // x: 1 to pass the frame through (CNC_DEBUG_VIEW).
    passthrough: vec4<f32>,
};

struct ExposureState {
    exposure: f32,
    // 0 until the first measurement.
    valid: f32,
};

// The game's `luminanceVector`.
const LUMINANCE = vec3<f32>(0.3, 0.59, 0.11);

@group(0) @binding(0) var scene: texture_2d<f32>;
@group(0) @binding(1) var scene_sampler: sampler;
@group(0) @binding(2) var<uniform> settings: FbPost;

@if(MEASURE) @group(0) @binding(3) var<storage, read_write> sums: array<vec2<f32>, 256>;
@if(MEASURE) @group(0) @binding(4) var<storage, read_write> state: ExposureState;
@if(!MEASURE) @group(0) @binding(3) var<storage, read> state: ExposureState;
@if(!MEASURE) @group(0) @binding(4) var bloom: texture_2d<f32>;
@if(!MEASURE) @group(0) @binding(5) var grain: texture_2d<f32>;

@if(MEASURE)
var<workgroup> partial: array<vec2<f32>, 256>;

@if(MEASURE)
fn reduce(index: u32) {
    for (var stride = 128u; stride > 0u; stride >>= 1u) {
        if index < stride {
            partial[index] += partial[index + stride];
        }
        workgroupBarrier();
    }
}

// Sum of ln(luminance + 1e-5) and the pixel count, per workgroup. 16×16 groups of 16×16 threads
// stride over the whole frame.
@if(MEASURE)
@compute @workgroup_size(16, 16, 1)
fn measure(
    @builtin(global_invocation_id) id: vec3<u32>,
    @builtin(local_invocation_index) index: u32,
    @builtin(workgroup_id) group: vec3<u32>,
) {
    let size = textureDimensions(scene);
    var sum = vec2<f32>(0.0);
    for (var y = id.y; y < size.y; y += 256u) {
        for (var x = id.x; x < size.x; x += 256u) {
            let lum = dot(textureLoad(scene, vec2<u32>(x, y), 0).rgb, LUMINANCE);
            sum += vec2(log(lum + 0.00001), 1.0);
        }
    }
    partial[index] = sum;
    workgroupBarrier();
    reduce(index);
    if index == 0u {
        sums[group.y * 16u + group.x] = partial[0];
    }
}

// Log-average luminance → exposure target → adaptation, as CnC.exe does it per frame.
@if(MEASURE)
@compute @workgroup_size(256, 1, 1)
fn adapt(@builtin(local_invocation_index) index: u32) {
    partial[index] = sums[index];
    workgroupBarrier();
    reduce(index);
    if index != 0u {
        return;
    }
    if settings.adapt.z > 0.0 {
        state.exposure = settings.adapt.z;
        state.valid = 1.0;
        return;
    }
    let average = exp(partial[0].x / max(partial[0].y, 1.0));
    // The game keeps the previous exposure when the reading is out of range.
    if average < 0.00001 || average > 10000.0 {
        return;
    }
    let wanted = clamp(settings.exposure.y / (average + 0.001), settings.exposure.z, settings.exposure.w);
    let adjust_time = settings.adapt.x;
    var t = 1.0;
    if state.valid != 0.0 && adjust_time > 0.01 {
        t = min(settings.adapt.y / adjust_time, 1.0);
    }
    state.exposure = mix(state.exposure, wanted, t);
    state.valid = 1.0;
}

fn srgb_to_linear(c: vec3<f32>) -> vec3<f32> {
    return select(pow((c + 0.055) / 1.055, vec3(2.4)), c / 12.92, c <= vec3(0.04045));
}

// The game's default `filmGrainColorScale` (no level sets one).
const FILM_GRAIN_SCALE: f32 = 0.005;

// Dx11/Tonemap: (scene + bloom) × exposure through the level's curve, the colour-grading LUT, then
// the vignette, plus film grain. The result is what the game writes to its 8-bit target.
@if(!MEASURE)
@fragment
fn tonemap(in: FullscreenVertexOutput) -> @location(0) vec4<f32> {
    if settings.passthrough.x > 0.0 {
        return vec4(textureSample(scene, scene_sampler, in.uv).rgb, 1.0);
    }
    let lit = textureSample(scene, scene_sampler, in.uv).rgb + textureSample(bloom, scene_sampler, in.uv).rgb * settings.bloom_scale.rgb;
    let x = max(lit * state.exposure, vec3(0.0));
    var display: vec3<f32>;
    let method = u32(settings.exposure.x);
    if method == 1u {
        // TonemapMethod_Filmic: Hejl/Burgess-Dawson, gamma included.
        let y = max(x - 0.004, vec3(0.0));
        display = (y * (6.2 * y + 0.5)) / (y * (6.2 * y + 1.7) + 0.06);
    } else if method == 2u {
        // TonemapMethod_FilmicNeutral: rational curve, then gamma 2 (sqrt).
        let a = 0.985521 * x;
        let curve = (a * (a + 0.058662)) / ((0.774597 * x + 0.048281) * (0.774597 * x + 1.24271));
        display = sqrt(curve);
    } else {
        // TonemapMethod_Linear: invGamma = 1 / 2.2.
        display = pow(x, vec3(1.0 / 2.2));
    }
    // The colour-grading LUT (colorGrading=1), which holds the user brightness.
    let b = settings.brightness;
    display = pow(max(saturate(display) + b.x, vec3(0.0)), vec3(b.y)) * b.z;
    let d = (in.uv - 0.5) * settings.vignette.xy;
    let v = pow(max(dot(d, d), 1e-8), settings.vignette.z) * settings.vignette.w;
    display *= 1.0 + v * (settings.vignette_color.rgb - 1.0);
    // Film grain: systems/postprocess/filmgrainnoise one texel per pixel (the game's texture
    // scale is the frame size / 512, its offset 0), centred and scaled by filmGrainColorScale.
    let noise = textureLoad(grain, vec2<u32>(in.position.xy) % textureDimensions(grain), 0).r;
    display += (noise - 0.5) * FILM_GRAIN_SCALE;
    // The game's target is 8-bit UNORM, and its stored values are the whole steps below (a
    // captured frame's tonemap, recomputed from its HDR inputs, matches to 0.2 levels that way
    // against 0.6 rounding). Bevy's target is sRGB and re-encodes this to `display`.
    display = floor(saturate(display) * 255.0 + 1e-3) / 255.0;
    return vec4(srgb_to_linear(display), 1.0);
}

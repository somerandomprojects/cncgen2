// Fog of war: darkens the lit scene by the player's vision, looked up at each pixel's world position.

import bevy_core_pipeline::fullscreen_vertex_shader::FullscreenVertexOutput;

struct FogSettings {
    world_from_clip: mat4x4<f32>,
    // xy: Bevy-space XZ minimum of the fog grid; zw: its size in metres.
    area: vec4<f32>,
    // x: brightness of unexplored ground, y: of explored-but-not-visible ground,
    // z: desaturation of explored ground, w: unused.
    shade: vec4<f32>,
};

@group(0) @binding(0) var screen: texture_2d<f32>;
@group(0) @binding(1) var screen_sampler: sampler;
@group(0) @binding(2) var<uniform> settings: FogSettings;
@group(0) @binding(3) var depth: texture_depth_2d;
@group(0) @binding(4) var fog: texture_2d<f32>;
@group(0) @binding(5) var fog_sampler: sampler;

@fragment
fn fragment(in: FullscreenVertexOutput) -> @location(0) vec4<f32> {
    let color = textureSample(screen, screen_sampler, in.uv);
    let size = vec2<f32>(textureDimensions(depth));
    let d = textureLoad(depth, vec2<i32>(in.uv * size), 0);
    // Reverse-Z: 0 is the far plane, i.e. the sky.
    if d <= 0.0 {
        return color;
    }
    let ndc = vec4<f32>(in.uv.x * 2.0 - 1.0, 1.0 - in.uv.y * 2.0, d, 1.0);
    let world = settings.world_from_clip * ndc;
    let p = world.xyz / world.w;
    let uv = (p.xz - settings.area.xy) / settings.area.zw;
    // 1 = visible, ~0.45 = explored, 0 = never seen. Outside the grid counts as never seen.
    var v = textureSampleLevel(fog, fog_sampler, uv, 0.0).r;
    if any(uv < vec2<f32>(0.0)) || any(uv > vec2<f32>(1.0)) {
        v = 0.0;
    }
    let explored = smoothstep(0.0, 0.45, v);
    let visible = smoothstep(0.45, 1.0, v);
    let brightness = mix(mix(settings.shade.x, settings.shade.y, explored), 1.0, visible);
    let luma = dot(color.rgb, vec3<f32>(0.2126, 0.7152, 0.0722));
    let desaturated = mix(color.rgb, vec3<f32>(luma), settings.shade.z * (1.0 - visible));
    return vec4<f32>(desaturated * brightness, color.a);
}

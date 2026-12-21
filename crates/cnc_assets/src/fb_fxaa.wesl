// The game's anti-aliasing (systems/shaderprogramdb, Dx11/FXAA quality=1 and 2, vendor=0): FXAA
// 3.11 "PC quality" on the 8-bit tonemapped frame, luma in alpha, with the preset's search steps
// and the game's constants (fb_fxaa.rs). Ported from the disassembly.

import bevy_core_pipeline::fullscreen_vertex_shader::FullscreenVertexOutput;

struct FxaaParams {
    // xy: one texel in uv; z: fxaaQualitySubpix; w: unused.
    frame: vec4<f32>,
    // x: fxaaQualityEdgeThreshold; y: fxaaQualityEdgeThresholdMin; z: search steps after the
    // first.
    thresholds: vec4<f32>,
    // Their lengths in texels.
    steps: array<vec4<f32>, 2>,
};

@group(0) @binding(0) var source: texture_2d<f32>;
@group(0) @binding(1) var linear: sampler;
@group(0) @binding(2) var<uniform> params: FxaaParams;

fn linear_to_srgb(c: vec3<f32>) -> vec3<f32> {
    return select(1.055 * pow(c, vec3(1.0 / 2.4)) - 0.055, c * 12.92, c <= vec3(0.0031308));
}

fn srgb_to_linear(c: vec3<f32>) -> vec3<f32> {
    return select(pow((c + 0.055) / 1.055, vec3(2.4)), c / 12.92, c <= vec3(0.04045));
}

// The tonemap's output as the game stores it: display values, luma in alpha (its UNORM target
// quantises both). The frame arrives linear, for Bevy's sRGB target.
@fragment
fn encode(in: FullscreenVertexOutput) -> @location(0) vec4<f32> {
    let display = linear_to_srgb(saturate(textureLoad(source, vec2<i32>(in.position.xy), 0).rgb));
    return vec4(display, dot(display, vec3(0.299, 0.587, 0.114)));
}

fn luma_at(p: vec2<i32>) -> f32 {
    let size = vec2<i32>(textureDimensions(source));
    return textureLoad(source, clamp(p, vec2(0), size - 1), 0).a;
}

fn luma_uv(uv: vec2<f32>) -> f32 {
    return textureSampleLevel(source, linear, uv, 0.0).a;
}

@fragment
fn fxaa(in: FullscreenVertexOutput) -> @location(0) vec4<f32> {
    let px = vec2<i32>(in.position.xy);
    let rcp = params.frame.xy;
    var pos_m = (vec2<f32>(px) + 0.5) * rcp;
    let rgby_m = textureSampleLevel(source, linear, pos_m, 0.0);
    let luma_m = rgby_m.a;
    var luma_s = luma_at(px + vec2(0, 1));
    var luma_e = luma_at(px + vec2(1, 0));
    let luma_se = luma_at(px + vec2(1, 1));
    var luma_n = luma_at(px + vec2(0, -1));
    let luma_w = luma_at(px + vec2(-1, 0));
    let luma_nw = luma_at(px + vec2(-1, -1));

    let range_max = max(max(luma_n, luma_w), max(luma_e, max(luma_s, luma_m)));
    let range_min = min(min(luma_n, luma_w), min(luma_e, min(luma_s, luma_m)));
    let range = range_max - range_min;
    if range < max(params.thresholds.y, range_max * params.thresholds.x) {
        return vec4(srgb_to_linear(rgby_m.rgb), 1.0);
    }

    let luma_ne = luma_at(px + vec2(1, -1));
    let luma_sw = luma_at(px + vec2(-1, 1));
    let luma_ns = luma_n + luma_s;
    let luma_we = luma_w + luma_e;
    let subpix_rcp_range = 1.0 / range;
    let subpix_nswe = luma_ns + luma_we;
    let edge_horz1 = -2.0 * luma_m + luma_ns;
    let edge_vert1 = -2.0 * luma_m + luma_we;
    let luma_nese = luma_ne + luma_se;
    let luma_nwne = luma_nw + luma_ne;
    let edge_horz2 = -2.0 * luma_e + luma_nese;
    let edge_vert2 = -2.0 * luma_n + luma_nwne;
    let luma_nwsw = luma_nw + luma_sw;
    let luma_swse = luma_sw + luma_se;
    let edge_horz4 = abs(edge_horz1) * 2.0 + abs(edge_horz2);
    let edge_vert4 = abs(edge_vert1) * 2.0 + abs(edge_vert2);
    let edge_horz3 = -2.0 * luma_w + luma_nwsw;
    let edge_vert3 = -2.0 * luma_s + luma_swse;
    let edge_horz = abs(edge_horz3) + edge_horz4;
    let edge_vert = abs(edge_vert3) + edge_vert4;
    let subpix_nwswnese = luma_nwsw + luma_nese;
    let horz_span = edge_horz >= edge_vert;
    var length_sign = rcp.x;
    let subpix_a = subpix_nswe * 2.0 + subpix_nwswnese;
    if !horz_span {
        luma_n = luma_w;
        luma_s = luma_e;
    } else {
        length_sign = rcp.y;
    }
    let subpix_b = subpix_a * (1.0 / 12.0) - luma_m;
    let gradient_n = luma_n - luma_m;
    let gradient_s = luma_s - luma_m;
    var luma_nn = luma_n + luma_m;
    let luma_ss = luma_s + luma_m;
    let pair_n = abs(gradient_n) >= abs(gradient_s);
    let gradient = max(abs(gradient_n), abs(gradient_s));
    if pair_n {
        length_sign = -length_sign;
    }
    let subpix_c = saturate(abs(subpix_b) * subpix_rcp_range);

    var pos_b = pos_m;
    let off_np = select(vec2(0.0, rcp.y), vec2(rcp.x, 0.0), horz_span);
    if !horz_span {
        pos_b.x += length_sign * 0.5;
    } else {
        pos_b.y += length_sign * 0.5;
    }
    var pos_n = pos_b - off_np;
    var pos_p = pos_b + off_np;
    let subpix_d = -2.0 * subpix_c + 3.0;
    var luma_end_n = luma_uv(pos_n);
    let subpix_e = subpix_c * subpix_c;
    var luma_end_p = luma_uv(pos_p);
    if !pair_n {
        luma_nn = luma_ss;
    }
    let gradient_scaled = gradient * 0.25;
    let luma_mm = luma_m - luma_nn * 0.5;
    let subpix_f = subpix_d * subpix_e;
    let luma_m_lt_zero = luma_mm < 0.0;
    luma_end_n -= luma_nn * 0.5;
    luma_end_p -= luma_nn * 0.5;
    var done_n = abs(luma_end_n) >= gradient_scaled;
    var done_p = abs(luma_end_p) >= gradient_scaled;
    let count = i32(params.thresholds.z);
    for (var i = 0; i < count; i++) {
        if done_n && done_p {
            break;
        }
        if i > 0 {
            if !done_n {
                luma_end_n = luma_uv(pos_n) - luma_nn * 0.5;
            }
            if !done_p {
                luma_end_p = luma_uv(pos_p) - luma_nn * 0.5;
            }
            done_n = abs(luma_end_n) >= gradient_scaled;
            done_p = abs(luma_end_p) >= gradient_scaled;
        }
        let step = params.steps[i / 4][i % 4];
        if !done_n {
            pos_n -= off_np * step;
        }
        if !done_p {
            pos_p += off_np * step;
        }
    }

    var dst_n = pos_m.x - pos_n.x;
    var dst_p = pos_p.x - pos_m.x;
    if !horz_span {
        dst_n = pos_m.y - pos_n.y;
        dst_p = pos_p.y - pos_m.y;
    }
    let good_span_n = (luma_end_n < 0.0) != luma_m_lt_zero;
    let span_length = dst_p + dst_n;
    let good_span_p = (luma_end_p < 0.0) != luma_m_lt_zero;
    let span_length_rcp = 1.0 / span_length;
    let direction_n = dst_n < dst_p;
    let dst = min(dst_n, dst_p);
    let good_span = select(good_span_p, good_span_n, direction_n);
    let subpix_g = subpix_f * subpix_f;
    let pixel_offset = dst * -span_length_rcp + 0.5;
    let subpix_h = subpix_g * params.frame.z;
    let pixel_offset_good = select(0.0, pixel_offset, good_span);
    let pixel_offset_subpix = max(pixel_offset_good, subpix_h);
    if !horz_span {
        pos_m.x += pixel_offset_subpix * length_sign;
    } else {
        pos_m.y += pixel_offset_subpix * length_sign;
    }
    return vec4(srgb_to_linear(textureSampleLevel(source, linear, pos_m, 0.0).rgb), 1.0);
}

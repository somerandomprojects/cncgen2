// Frostbite 2 (C&C 2013) outdoor lighting, ported from the game's compiled shaders
// (systems/shaderprogramdb, Dx11/DeferredOutdoorLightTile key=1; constants from src/lighting.rs).
// Everything is in the game's light units (sun colour ~1); the frame is exposed later by fb_post.

import bevy_pbr::render::{
    mesh_view_bindings as view_bindings,
    shadows::{get_cascade_index, world_to_directional_light_local},
    shadow_sampling::sample_shadow_map_hardware,
};

struct FbLight {
    // xyz: unit vector towards the sun (g_lightDir).
    sun_dir: vec4<f32>,
    // rgb: OutdoorLight SunColor (g_keyColor); w: SunSpecularScale.
    key_color: vec4<f32>,
    // rgb: OutdoorLight SkyColor (g_topColor); w: SkyEnvmapShadowScale (g_envmapParams.w).
    top_color: vec4<f32>,
    // rgb: OutdoorLight GroundColor (g_bottomColor); w: sky envmap decode scale
    // (g_skyEnvmap8BitTexInvScale), 0 without an envmap.
    bottom_color: vec4<f32>,
    // xyz: g_hemisphereDir.
    hemisphere_dir: vec4<f32>,
    // x: CNC_DEBUG_VIEW (lighting.rs): 0 lit, 1 albedo, 2 normal, 3 ao.
    debug: vec4<f32>,
};

// The G-buffer quantity CNC_DEBUG_VIEW asks for, encoded as the game stores it, made linear for
// the sRGB target (the post chain passes it through); `lit` otherwise.
fn debug_view(light: FbLight, lit: vec3<f32>, albedo: vec3<f32>, n: vec3<f32>) -> vec3<f32> {
    let mode = u32(light.debug.x);
    var display: vec3<f32>;
    if mode == 1u {
        display = sqrt(saturate(albedo));
    } else if mode == 2u {
        display = vec3(-n.x, n.y, -n.z) * 0.5 + 0.5;
    } else if mode == 3u {
        display = vec3(1.0);
    } else {
        return lit;
    }
    return select(pow((display + 0.055) / 1.055, vec3(2.4)), display / 12.92, display <= vec3(0.04045));
}

// The normal as the game's lighting reads it back from its G-buffer. The G-buffer pass normalises
// with `rsq`, so where a mesh's interpolated normal passes through zero it writes NaN, which the
// 8-bit UNORM target stores as 0; the lighting pass decodes that to (−1, −1, −1) and normalises
// it. Every other normal passes unchanged (its 8-bit rounding aside).
fn gbuffer_normal(n: vec3<f32>) -> vec3<f32> {
    // Comparisons, not isNan(): shader compilers may fold those away.
    if abs(n.x) <= 2.0 && abs(n.y) <= 2.0 && abs(n.z) <= 2.0 {
        return n;
    }
    // Game (−1, −1, −1) in Bevy space.
    return vec3(1.0, -1.0, 1.0) * inverseSqrt(3.0);
}

// The game's sun shadow filter (systems/shaderprogramdb, Dx10Plus/DeferredShadow quality=1): nine
// bilinear compare taps over 5×5 texels, weighted per axis 6−4s, 9 and 2+4s (s: the sample's
// sub-texel position), i.e. texel weights 2, 4, 5, 4, 2 out of 17, normalised by 17² = 289.
fn fb_shadow_filter(light_local: vec2<f32>, depth: f32, array_index: i32) -> f32 {
    let size = vec2<f32>(textureDimensions(view_bindings::directional_shadow_textures));
    let inv = 1.0 / size;
    let uv = light_local * size;
    var base = floor(uv + 0.5);
    let s = uv.x + 0.5 - base.x;
    let t = uv.y + 0.5 - base.y;
    base = (base - 0.5) * inv;

    let uw = vec3(6.0 - 4.0 * s, 9.0, 2.0 + 4.0 * s);
    let u = vec3((4.0 - 2.0 * s) / uw.x - 2.0, (4.0 + s) / 9.0, s / uw.z + 2.0);
    let vw = vec3(6.0 - 4.0 * t, 9.0, 2.0 + 4.0 * t);
    let v = vec3((4.0 - 2.0 * t) / vw.x - 2.0, (4.0 + t) / 9.0, t / vw.z + 2.0);

    var sum = 0.0;
    for (var j = 0; j < 3; j++) {
        for (var i = 0; i < 3; i++) {
            sum += uw[i] * vw[j] * sample_shadow_map_hardware(base + vec2(u[i], v[j]) * inv, depth, array_index);
        }
    }
    return sum / 289.0;
}

// One cascade's shadow, biased as Bevy's `sample_directional_cascade` does, filtered as the game does.
fn fb_cascade_shadow(cascade_index: u32, frag_position: vec4<f32>, normal: vec3<f32>) -> f32 {
    let light = &view_bindings::lights.directional_lights[0];
    let cascade = &(*light).cascades[cascade_index];
    let normal_offset = (*light).shadow_normal_bias * (*cascade).texel_size * normal;
    let depth_offset = (*light).shadow_depth_bias * (*light).direction_to_light.xyz;
    let offset_position = vec4(frag_position.xyz + normal_offset + depth_offset, frag_position.w);
    let light_local = world_to_directional_light_local(0u, cascade_index, offset_position);
    if light_local.w == 0.0 {
        return 1.0;
    }
    return fb_shadow_filter(light_local.xy, light_local.z, i32((*light).depth_texture_base_index + cascade_index));
}

// Sun shadow from Bevy's cascades (stands in for the game's single view-fitted shadow map) with
// the game's filter; neighbouring cascades blend across their overlap.
fn sun_shadow(world_position: vec4<f32>, normal: vec3<f32>, frag_coord: vec2<f32>) -> f32 {
    if view_bindings::lights.n_directional_lights == 0u {
        return 1.0;
    }
    let view = view_bindings::view.view_from_world;
    let view_z = dot(vec4(view[0].z, view[1].z, view[2].z, view[3].z), world_position);
    let light = &view_bindings::lights.directional_lights[0];
    let index = get_cascade_index(0u, view_z);
    if index >= (*light).num_cascades {
        return 1.0;
    }
    var shadow = fb_cascade_shadow(index, world_position, normal);
    let next = index + 1u;
    if next < (*light).num_cascades {
        let far_bound = (*light).cascades[index].far_bound;
        let next_near = (1.0 - (*light).cascades_overlap_proportion) * far_bound;
        if -view_z >= next_near {
            shadow = mix(shadow, fb_cascade_shadow(next, world_position, normal), (-view_z - next_near) / (far_bound - next_near));
        }
    }
    return shadow;
}

// The outdoor light pass for one G-buffer texel.
// albedo: linear diffuse colour; spec: specular intensity (SSO red); gloss: SSO green;
// tinted: G-buffer material id 1 (all meshes), whose specular is tinted by the albedo;
// occlusion: screen-space AO. The game lights without it and then multiplies the whole lit
// frame by it (Dx11/HorizonBasedAO_CompositeTemporal and Dx11/SSAO_DilateDraw blend with
// dest × src onto the HDR target before the sky), so it darkens sun and specular too.
// The game adds the G-buffer's radiosity (Enlighten lightmaps and light probes) to the ambient
// term; the levels ship no Enlighten data, so it is absent here.
fn shade(
    light: FbLight,
    envmap: texture_cube<f32>,
    envmap_sampler: sampler,
    albedo: vec3<f32>,
    spec: f32,
    gloss_in: f32,
    tinted: bool,
    n: vec3<f32>,
    world_position: vec3<f32>,
    shadow: f32,
    occlusion: f32,
) -> vec3<f32> {
    let v = normalize(world_position - view_bindings::view.world_position);
    let l = light.sun_dir.xyz;
    // Gloss only counts where there is specular.
    let gloss = select(0.0, gloss_in, spec > 0.0);

    // Normalised Blinn-Phong sun specular.
    let power = exp2(gloss * 10.0 + 1.0);
    let ndl = saturate(dot(n, l));
    let h = normalize(l - v);
    let blinn = pow(saturate(dot(h, n)), power) * ndl * (power + 8.0) * 0.125;
    let sun_specular = blinn * light.key_color.rgb * light.key_color.w;


    // Sky envmap reflection, no Fresnel; rough surfaces read blurrier mips. The cubemap is looked
    // up with the game-space direction (Bevy space is the game's turned half a turn about +Y).
    let r = reflect(v, n);
    let env_shadow = mix(light.top_color.w, 1.0, shadow);
    let env = textureSampleLevel(envmap, envmap_sampler, vec3(-r.x, r.y, -r.z), (1.0 - gloss) * 10.0).rgb
        * light.bottom_color.w * env_shadow;

    let spec_color = select(vec3(spec), albedo * spec, tinted);
    return shade_diffuse(light, albedo, n, shadow, occlusion) + spec_color * (sun_specular * shadow + env) * occlusion;
}

// Sun plus hemisphere ambient on a diffuse surface, then the AO multiply (see `shade`).
fn shade_diffuse(light: FbLight, albedo: vec3<f32>, n: vec3<f32>, shadow: f32, occlusion: f32) -> vec3<f32> {
    let ndl = saturate(dot(n, light.sun_dir.xyz));
    let hemi = mix(light.bottom_color.rgb, light.top_color.rgb, dot(n, light.hemisphere_dir.xyz) * 0.5 + 0.5);
    return albedo * (ndl * light.key_color.rgb * shadow + hemi) * occlusion;
}

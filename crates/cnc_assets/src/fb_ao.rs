//! The game's screen-space ambient occlusion, ported from `systems/shaderprogramdb` with the
//! constants of captured frames. The game lights its G-buffer without AO and then multiplies the
//! lit frame by it, before the sky and transparent passes; here that multiply runs between the
//! opaque and transparent main passes.
//!
//! Medium quality, `Dx11/SSAO`: `Dx11/WriteHalfResZ linearZ=1` keeps the farthest of each 2×2
//! block of depths as linear depth at half size; the SSAO pass compares each pixel's depth with
//! three pairs of mirrored samples on two rings, the pairs turned per pixel by a 4×4 rotation
//! texture, and writes `min(ring sums) / 6 + 0.5`; `SeperableFilter size=9` blurs it across
//! (nine texels) and down (five bilinear taps), both a Gaussian of σ = 3 ([`ssao_blur`]); and
//! `Dx11/SSAO_DilateDraw` multiplies the frame by `1 + SsaoFade · (a³ − 1)`, `a` the smallest AO
//! of the four half-size texels around each pixel.
//!
//! High quality, `Dx11/HorizonBasedAO quality=1 vectorized=1` (NVIDIA's HBAO): at half size, from
//! linear depth sampled at every other pixel (`DownsampleDepthHalfSingleSample`), six directions
//! 60° apart turned and jittered per pixel by a 4×4 random texture, up to `g_stepCount` (3) steps
//! within `HbaoRadius` metres and 5% of the width, horizon angles attenuated by `HbaoAttenuation`,
//! `ao = 1 − sum · HbaoContrast / 6`. `PackAODepth` brings it to full size beside a depth scaled
//! for the bilateral blur (`g_Sharpness` 8, four times that within 2 m), `BlurPS` blurs it across
//! and `CompositeTemporal` down (nine taps a side, Gaussian σ = 4.5 texels times
//! `exp(−Δdepth²)`), raises it to `HbaoPowerExponent` and multiplies the frame by it. Its temporal
//! filter averages with earlier frames' AO (and `NoiseDetection` turns that off where the AO is
//! noisy); the AO of an unchanged view is the same every frame, so it is left out.

use std::num::NonZero;

use bevy::core_pipeline::core_3d::{main_opaque_pass_3d, main_transparent_pass_3d};
use bevy::core_pipeline::prepass::ViewPrepassTextures;
use bevy::core_pipeline::{Core3d, Core3dSystems, FullscreenShader};
use bevy::prelude::*;
use bevy::render::extract_component::{ExtractComponent, ExtractComponentPlugin};
use bevy::render::render_resource::binding_types::{sampler, texture_2d, texture_depth_2d, uniform_buffer_sized};
use bevy::render::render_resource::{
    BindGroupEntries, BindGroupLayoutDescriptor, BindGroupLayoutEntries, BlendComponent, BlendFactor, BlendOperation, BlendState,
    BufferInitDescriptor, BufferUsages, CachedRenderPipelineId, ColorTargetState, ColorWrites, Extent3d, FilterMode, FragmentState, LoadOp,
    Operations, PipelineCache, RenderPassColorAttachment, RenderPassDescriptor, RenderPipeline, RenderPipelineDescriptor, Sampler,
    SamplerBindingType, SamplerDescriptor, ShaderStages, StoreOp, TextureDescriptor, TextureDimension, TextureFormat, TextureSampleType,
    TextureUsages, TextureView,
};
use bevy::render::renderer::{RenderContext, RenderDevice, ViewQuery};
use bevy::render::texture::{CachedTexture, TextureCache};
use bevy::render::view::{ExtractedView, ViewTarget};
use bevy::render::{Render, RenderApp, RenderStartup, RenderSystems};
use bevy::shader::ShaderRef;

use crate::fb_bloom::{fold, gaussian};
use crate::quality::Quality;

/// `DynamicAOComponentData` of the level's visual environment.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct AoSettings {
    pub ssao_fade: f32,
    pub ssao_radius: f32,
    /// `SsaoMaxDistanceInner`, `SsaoMaxDistanceOuter`.
    pub ssao_max_distance: Vec2,
    pub hbao_radius: f32,
    pub hbao_angle_bias: f32,
    pub hbao_attenuation: f32,
    pub hbao_contrast: f32,
    pub hbao_max_footprint_radius: f32,
    pub hbao_power_exponent: f32,
}

/// The game's AO technique for a quality preset (`Scripts/UserOptions/DefaultValues.lua`:
/// medium uses SSAO, high and ultra HBAO).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AoMethod {
    Ssao,
    Hbao,
}

impl AoMethod {
    /// The [`Quality::from_env`] preset's: SSAO up to medium, HBAO above.
    pub fn from_env() -> AoMethod {
        if Quality::from_env() <= Quality::Medium { AoMethod::Ssao } else { AoMethod::Hbao }
    }
}

#[derive(Component, Clone, Copy, ExtractComponent)]
#[extract_app(RenderApp)]
pub struct FbAo {
    settings: AoSettings,
    method: AoMethod,
}

impl FbAo {
    pub fn new(settings: AoSettings, method: AoMethod) -> FbAo {
        FbAo { settings, method }
    }
}

/// The SSAO ring radii for a level's `SsaoRadius`: a captured frame has `g_ssaoRadius` (5, 0) with
/// `SsaoRadius` 1 (the second ring sits on the pixel itself).
pub fn ssao_radii(settings: &AoSettings) -> Vec2 {
    Vec2::new(5.0 * settings.ssao_radius, 0.0)
}

/// The SSAO blur: nine texel weights across, then five bilinear taps (offset in texels, weight)
/// down, of a Gaussian of σ = 3.
pub fn ssao_blur() -> ([f32; 9], [(f32, f32); 5]) {
    let w = gaussian(3.0, 4);
    (w.clone().try_into().expect("nine taps"), fold(&w).try_into().expect("nine taps fold into five"))
}

/// The game's 4×4 SSAO rotation texture (red, green per texel, rows top to bottom), as a captured
/// frame holds it: unit vectors `(r, g) · 2 − 1`.
const SSAO_ROTATIONS: [[u8; 2]; 16] = [
    [217, 217],
    [152, 252],
    [198, 233],
    [252, 152],
    [254, 128],
    [233, 57],
    [152, 3],
    [245, 176],
    [245, 79],
    [176, 245],
    [176, 10],
    [233, 198],
    [128, 255],
    [198, 22],
    [217, 38],
    [252, 103],
];

/// HBAO constants of a captured frame at the high preset: `g_stepCount`, `g_MaxScreenFraction`
/// and the blur's `g_Sharpness`.
const HBAO_STEPS: f32 = 3.0;
const HBAO_MAX_SCREEN_FRACTION: f32 = 0.05;
const HBAO_SHARPNESS: f32 = 8.0;

/// The 4×4 corner HBAO reads of its random texture (`g_RandTexCoordMask` 3; 64×64
/// R16G16B16A16_SNORM in the captured frame): a direction's cosine and sine, and a step jitter.
const HBAO_RANDOM: [[i16; 3]; 16] = [
    [16750, 28161, 1842],
    [24803, 21411, 28709],
    [31441, 9226, 22291],
    [17087, 27959, 12871],
    [25299, 20822, 4659],
    [29354, 14558, 31241],
    [32398, 4900, 7932],
    [31000, 10614, 15665],
    [32563, 3650, 5178],
    [24118, 22180, 17210],
    [31323, 9619, 3873],
    [31509, 8991, 5007],
    [25261, 20869, 1859],
    [32351, 5200, 14694],
    [20983, 25166, 14464],
    [17431, 27745, 25801],
];

/// Depth beyond the game's far plane (20 km) reads as the far plane.
const FAR: f32 = 20000.0;

pub struct FbAoPlugin;

impl Plugin for FbAoPlugin {
    fn build(&self, app: &mut App) {
        bevy::asset::embedded_asset!(app, "fb_ao.wesl");
        app.add_plugins(ExtractComponentPlugin::<FbAo>::default());
        let Some(render_app) = app.get_sub_app_mut(RenderApp) else { return };
        render_app
            .add_systems(RenderStartup, init_pipeline)
            .add_systems(Render, prepare.in_set(RenderSystems::PrepareResources))
            .add_systems(Core3d, ao.in_set(Core3dSystems::MainPass).after(main_opaque_pass_3d).before(main_transparent_pass_3d));
    }
}

#[derive(Resource)]
struct AoPipeline {
    layout: BindGroupLayoutDescriptor,
    linear: Sampler,
    point: Sampler,
    half_z: CachedRenderPipelineId,
    half_z_single: CachedRenderPipelineId,
    ssao: CachedRenderPipelineId,
    hbao: CachedRenderPipelineId,
    pack: CachedRenderPipelineId,
    bilateral_h: CachedRenderPipelineId,
    hbao_composite: CachedRenderPipelineId,
    blur_h: CachedRenderPipelineId,
    blur_v: CachedRenderPipelineId,
    composite: CachedRenderPipelineId,
}

#[derive(Component)]
struct AoTextures {
    half_z: CachedTexture,
    ao: CachedTexture,
    temp: CachedTexture,
    /// Full size, HBAO's (AO, blur depth) pairs.
    packed: CachedTexture,
    packed_temp: CachedTexture,
}

/// Uniform: see `fb_ao.wesl`.
const UNIFORM_BYTES: u64 = 16 * (4 + 16 + 3 + 3 + 4 + 16);

fn init_pipeline(
    mut commands: Commands,
    device: Res<RenderDevice>,
    assets: Res<AssetServer>,
    vertex: Res<FullscreenShader>,
    cache: Res<PipelineCache>,
) {
    let layout = BindGroupLayoutDescriptor::new(
        "fb_ao_layout",
        &BindGroupLayoutEntries::sequential(
            ShaderStages::FRAGMENT,
            (
                uniform_buffer_sized(false, NonZero::new(UNIFORM_BYTES)),
                texture_depth_2d(),
                texture_2d(TextureSampleType::Float { filterable: false }),
                texture_2d(TextureSampleType::Float { filterable: true }),
                sampler(SamplerBindingType::Filtering),
                sampler(SamplerBindingType::Filtering),
            ),
        ),
    );
    let shader: Handle<Shader> = match ShaderRef::from("embedded://cnc_assets/fb_ao.wesl") {
        ShaderRef::Path(path) => assets.load(path),
        _ => unreachable!("embedded shader path"),
    };
    let pipeline = |entry: &'static str, format: TextureFormat, blend: Option<BlendState>| {
        cache.queue_render_pipeline(RenderPipelineDescriptor {
            label: Some(format!("fb_ao_{entry}").into()),
            layout: vec![layout.clone()],
            vertex: vertex.to_vertex_state(),
            fragment: Some(FragmentState {
                shader: shader.clone(),
                entry_point: Some(entry.into()),
                targets: vec![Some(ColorTargetState { format, blend, write_mask: ColorWrites::ALL })],
                ..default()
            }),
            ..default()
        })
    };
    // `SSAO_DilateDraw`: the frame times the AO (`DestColor`, `Zero`).
    let multiply = BlendState {
        color: BlendComponent { src_factor: BlendFactor::Dst, dst_factor: BlendFactor::Zero, operation: BlendOperation::Add },
        alpha: BlendComponent { src_factor: BlendFactor::Zero, dst_factor: BlendFactor::One, operation: BlendOperation::Add },
    };
    let sampler_with = |filter| device.create_sampler(&SamplerDescriptor { mag_filter: filter, min_filter: filter, ..default() });
    commands.insert_resource(AoPipeline {
        linear: sampler_with(FilterMode::Linear),
        point: sampler_with(FilterMode::Nearest),
        half_z: pipeline("write_half_z", TextureFormat::R32Float, None),
        half_z_single: pipeline("write_half_z_single", TextureFormat::R32Float, None),
        ssao: pipeline("ssao", TextureFormat::Rgba8Unorm, None),
        hbao: pipeline("hbao", TextureFormat::Rgba8Unorm, None),
        pack: pipeline("pack_ao_depth", TextureFormat::Rg16Float, None),
        bilateral_h: pipeline("bilateral_h", TextureFormat::Rg16Float, None),
        hbao_composite: pipeline("hbao_composite", TextureFormat::Rgba16Float, Some(multiply)),
        blur_h: pipeline("blur_h", TextureFormat::Rgba8Unorm, None),
        blur_v: pipeline("blur_v", TextureFormat::Rgba8Unorm, None),
        composite: pipeline("composite", TextureFormat::Rgba16Float, Some(multiply)),
        layout,
    });
}

fn prepare(mut commands: Commands, mut cache: ResMut<TextureCache>, device: Res<RenderDevice>, views: Query<(Entity, &ExtractedView), With<FbAo>>) {
    for (entity, view) in &views {
        let full = view.viewport.zw();
        let half = (full / 2).max(UVec2::ONE);
        let mut texture = |label: &'static str, format: TextureFormat, size: UVec2| {
            cache.get(
                &device,
                TextureDescriptor {
                    label: Some(label),
                    size: Extent3d { width: size.x, height: size.y, depth_or_array_layers: 1 },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: TextureDimension::D2,
                    format,
                    usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::TEXTURE_BINDING,
                    view_formats: &[],
                },
            )
        };
        commands.entity(entity).insert(AoTextures {
            half_z: texture("fb_ao_half_z", TextureFormat::R32Float, half),
            ao: texture("fb_ao", TextureFormat::Rgba8Unorm, half),
            temp: texture("fb_ao_temp", TextureFormat::Rgba8Unorm, half),
            packed: texture("fb_ao_packed", TextureFormat::Rg16Float, full),
            packed_temp: texture("fb_ao_packed_temp", TextureFormat::Rg16Float, full),
        });
    }
}

fn uniform_bytes(ao: &FbAo, view: &ExtractedView, half: Vec2) -> Vec<u8> {
    let s = &ao.settings;
    let radii = ssao_radii(s);
    // Bevy's perspective is infinite and reversed: view depth = near / device depth.
    let near = view.clip_from_view.w_axis.z;
    let mut v: Vec<f32> = vec![half.x, half.y, 1.0 / half.x, 1.0 / half.y];
    v.extend([s.ssao_fade, s.ssao_max_distance.x, s.ssao_max_distance.y, near]);
    v.extend([radii.x, radii.y, half.y / half.x, FAR]);
    v.extend([0.0; 4]);
    for [r, g] in SSAO_ROTATIONS {
        v.extend([r as f32 / 255.0 * 2.0 - 1.0, g as f32 / 255.0 * 2.0 - 1.0, 0.0, 0.0]);
    }
    let (across, down) = ssao_blur();
    v.extend(across);
    v.extend([0.0; 3]);
    v.extend(down.iter().flat_map(|&(o, w)| [o, w]));
    v.extend([0.0; 2]);
    // HBAO: the focal lengths are the projection's x and y scales.
    let focal = Vec2::new(view.clip_from_view.x_axis.x, view.clip_from_view.y_axis.y);
    v.extend([focal.x, focal.y, 1.0 / focal.x, 1.0 / focal.y]);
    v.extend([HBAO_STEPS, s.hbao_radius, 1.0 / s.hbao_radius, s.hbao_radius * s.hbao_radius]);
    v.extend([s.hbao_angle_bias.tan(), s.hbao_attenuation, s.hbao_contrast, HBAO_MAX_SCREEN_FRACTION]);
    v.extend([HBAO_SHARPNESS, s.hbao_power_exponent, 0.0, 0.0]);
    for [x, y, z] in HBAO_RANDOM {
        v.extend([x as f32 / 32767.0, y as f32 / 32767.0, z as f32 / 32767.0, 0.0]);
    }
    v.into_iter().flat_map(f32::to_le_bytes).collect()
}

fn ao(
    view: ViewQuery<(&ViewTarget, &ExtractedView, &FbAo, &AoTextures, &ViewPrepassTextures)>,
    pipeline: Option<Res<AoPipeline>>,
    cache: Res<PipelineCache>,
    device: Res<RenderDevice>,
    mut ctx: RenderContext,
) {
    let (target, extracted, ao, textures, prepass) = view.into_inner();
    let Some(pipeline) = pipeline else { return };
    let Some(depth) = prepass.depth_only_view() else { return };
    let ids = [
        pipeline.half_z,
        pipeline.ssao,
        pipeline.blur_h,
        pipeline.blur_v,
        pipeline.composite,
        pipeline.half_z_single,
        pipeline.hbao,
        pipeline.pack,
        pipeline.bilateral_h,
        pipeline.hbao_composite,
    ];
    let Some([half_z, ssao, blur_h, blur_v, composite, half_z_single, hbao, pack, bilateral_h, hbao_composite]) =
        ids.iter().map(|id| cache.get_render_pipeline(*id)).collect::<Option<Vec<_>>>().and_then(|v| <[&RenderPipeline; 10]>::try_from(v).ok())
    else {
        return;
    };
    let half = Vec2::new(textures.half_z.texture.width() as f32, textures.half_z.texture.height() as f32);
    let params = device.create_buffer_with_data(&BufferInitDescriptor {
        label: Some("fb_ao_params"),
        contents: &uniform_bytes(ao, extracted, half),
        usage: BufferUsages::UNIFORM,
    });
    let layout = cache.get_bind_group_layout(&pipeline.layout);
    // `half_z` is what the SSAO pass reads; the half-depth pass, which writes it, gets another.
    let mut pass = |half_z: &TextureView, source: &TextureView, dest: &TextureView, render: &RenderPipeline, load: LoadOp<_>| {
        let group = device.create_bind_group(
            "fb_ao",
            &layout,
            &BindGroupEntries::sequential((params.as_entire_binding(), depth, half_z, source, &pipeline.linear, &pipeline.point)),
        );
        let mut p = ctx.command_encoder().begin_render_pass(&RenderPassDescriptor {
            label: Some("fb_ao"),
            color_attachments: &[Some(RenderPassColorAttachment {
                view: dest,
                depth_slice: None,
                resolve_target: None,
                ops: Operations { load, store: StoreOp::Store },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        p.set_pipeline(render);
        p.set_bind_group(0, &group, &[]);
        p.draw(0..3, 0..1);
    };
    let clear = LoadOp::Clear(Default::default());
    let z = &textures.half_z.default_view;
    match ao.method {
        AoMethod::Hbao => {
            pass(&textures.temp.default_view, &textures.ao.default_view, z, half_z_single, clear);
            pass(z, &textures.temp.default_view, &textures.ao.default_view, hbao, clear);
            pass(z, &textures.ao.default_view, &textures.packed.default_view, pack, clear);
            pass(z, &textures.packed.default_view, &textures.packed_temp.default_view, bilateral_h, clear);
            pass(z, &textures.packed_temp.default_view, target.main_texture_view(), hbao_composite, LoadOp::Load);
        }
        AoMethod::Ssao => {
            pass(&textures.temp.default_view, &textures.ao.default_view, z, half_z, clear);
            pass(z, &textures.temp.default_view, &textures.ao.default_view, ssao, clear);
            pass(z, &textures.ao.default_view, &textures.temp.default_view, blur_h, clear);
            pass(z, &textures.temp.default_view, &textures.ao.default_view, blur_v, clear);
            pass(z, &textures.ao.default_view, target.main_texture_view(), composite, LoadOp::Load);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ssao_blur_is_the_captured_kernel() {
        // `seperableKernelWeights` of the captured SSAO blurs at 640×360: across, nine weights;
        // down, (offset in uv, weight) pairs, 1/360 per texel, and the last tap four texels down.
        let across = [0.0629702, 0.0929025, 0.122649, 0.144893, 0.15317, 0.144893, 0.122649, 0.0929025, 0.0629702];
        let down = [(-0.00945551, 0.155873), (-0.00405119, 0.267542), (0.00135032, 0.298063), (0.00675277, 0.215552), (4.0 / 360.0, 0.0629702)];
        let (a, d) = ssao_blur();
        for (w, c) in a.iter().zip(across) {
            assert!((w - c).abs() < 2e-6, "{w} vs {c}");
        }
        for ((o, w), (co, cw)) in d.iter().zip(down) {
            assert!((o / 360.0 - co).abs() < 2e-6, "offset {} vs {co}", o / 360.0);
            assert!((w - cw).abs() < 2e-6, "weight {w} vs {cw}");
        }
    }

    #[test]
    fn ssao_radius_scales_the_levels_setting_as_captured() {
        let settings = AoSettings { ssao_radius: 1.0, ..default() };
        assert_eq!(ssao_radii(&settings), Vec2::new(5.0, 0.0));
    }
}

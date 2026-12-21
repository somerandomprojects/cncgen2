//! The game's auto-exposure and tonemap, recovered from `systems/shaderprogramdb` and CnC.exe.
//!
//! Exposure (CnC.exe, the post-process system's luminance readback, ~0x8e5ab9):
//! `average = exp(mean(ln(dot(rgb, (0.3, 0.59, 0.11)) + 1e-5)))` over the HDR frame,
//! `target = clamp(MiddleGray / (average + 0.001), MinExposure, MaxExposure)`, and each frame
//! `exposure += (target - exposure) · min(dt / ExposureAdjustTime, 1)`. Readings outside
//! [1e-5, 1e4] keep the previous exposure.
//!
//! Tonemap (`Dx11/Tonemap`): `(scene + bloom · BloomScale) · exposure` through the level's
//! `TonemapMethod` curve, the colour-grading LUT, then the vignette; see `fb_post.wesl`.
//!
//! The colour-grading LUT carries the menu's brightness slider (CnC.exe ~0x9c3980, defaults from
//! the `GlobalPostProcessSettings` constructor ~0x13ef580): with `UIBrightnessNorm` b,
//! `g = 0.7 + 0.6·b` below the middle and `1 + 0.6·(b − 0.5)` above it (`UserBrightnessMin` 0.7,
//! `UserBrightnessMax` 1.3), and each display value becomes
//! `max(x + (g − 1)·0.05, 0)^(1/g) · min(g, 1)` (`UserBrightnessAddScale` 0.05,
//! `UserBrightnessMulScale` 1; `LUTGamma*` 1 and no curb offset). The default b = 0.5 is the
//! identity.

use std::collections::HashMap;
use std::num::NonZero;

use bevy::core_pipeline::{Core3d, Core3dSystems, FullscreenShader};
use bevy::prelude::*;
use bevy::render::extract_component::{ComponentUniforms, DynamicUniformIndex, UniformComponentPlugin};
use bevy::render::render_resource::binding_types::{sampler, storage_buffer_read_only_sized, storage_buffer_sized, texture_2d, uniform_buffer};
use bevy::render::render_resource::{
    BindGroupEntries, BindGroupLayoutDescriptor, BindGroupLayoutEntries, Buffer, BufferInitDescriptor, BufferUsages, CachedComputePipelineId,
    CachedRenderPipelineId, ColorTargetState, ColorWrites, ComputePassDescriptor, ComputePipelineDescriptor, FilterMode, FragmentState, Operations,
    PipelineCache, RenderPassColorAttachment, RenderPassDescriptor, RenderPipelineDescriptor, Sampler, SamplerBindingType, SamplerDescriptor,
    ShaderStages, ShaderType, TextureFormat, TextureSampleType,
};
use bevy::render::renderer::{RenderContext, RenderDevice, ViewQuery};
use bevy::render::sync_world::RenderEntity;
use bevy::render::view::{ExtractedView, ViewTarget};
use bevy::render::{Extract, ExtractSchedule, Render, RenderApp, RenderStartup, RenderSystems};
use bevy::shader::ShaderRef;

use crate::lighting::{Tonemap, Vignette};

/// Per-camera exposure and tonemap settings (`TonemapComponentData`, `VignetteComponentData`).
#[derive(Component, Clone, Copy, ShaderType, Default)]
pub struct FbPost {
    /// x: `TonemapMethod`, y: `MiddleGray`, z: `MinExposure`, w: `MaxExposure`.
    exposure: Vec4,
    /// x: `ExposureAdjustTime`, y: this frame's time step, z: a fixed exposure (`CNC_EXPOSURE`;
    /// 0 adapts).
    adapt: Vec4,
    /// xy: `Scale`, z: `Exponent`, w: `Opacity` (0 without a vignette).
    vignette: Vec4,
    vignette_color: Vec4,
    /// The brightness LUT: x: (g − 1)·AddScale, y: 1/g, z: min(g·MulScale, 1).
    brightness: Vec4,
    /// rgb: `BloomScale`, the bloom's tint (`fb_bloom`).
    bloom_scale: Vec4,
    /// x: 1 to pass the frame through untouched (`CNC_DEBUG_VIEW`).
    passthrough: Vec4,
}

/// `CNC_EXPOSURE`: holds the exposure (the tonemap's `colorScale`) instead of adapting it, e.g. to
/// a captured frame's (tools/pixelmatch).
fn fixed_exposure() -> Option<f32> {
    std::env::var("CNC_EXPOSURE").ok()?.parse().ok().filter(|e: &f32| *e > 0.0)
}

/// The menu brightness slider's default (`UIBrightnessNorm`).
pub const DEFAULT_BRIGHTNESS: f32 = 0.5;

/// The brightness LUT's gamma `g` for a slider position in [0, 1].
pub fn brightness_gamma(norm: f32) -> f32 {
    const MIN: f32 = 0.7;
    const MAX: f32 = 1.3;
    if norm <= 0.5 { MIN + (1.0 - MIN) * norm * 2.0 } else { 1.0 + (MAX - 1.0) * (norm - 0.5) * 2.0 }
}

impl FbPost {
    /// Whether the post chain leaves the frame as it is (a `CNC_DEBUG_VIEW`).
    pub fn passthrough(&self) -> bool {
        self.passthrough.x > 0.0
    }

    /// Sets the menu brightness slider (0..1, [`DEFAULT_BRIGHTNESS`] is neutral).
    pub fn with_brightness(mut self, norm: f32) -> Self {
        let g = brightness_gamma(norm.clamp(0.0, 1.0));
        self.brightness = Vec4::new((g - 1.0) * 0.05, 1.0 / g, g.min(1.0), 0.0);
        self
    }

    pub fn new(tonemap: &Tonemap, vignette: Option<&Vignette>) -> Self {
        let (vignette, vignette_color) = match vignette {
            Some(v) => (Vec4::new(v.scale.x, v.scale.y, v.exponent, v.opacity), v.color.extend(1.0)),
            None => (Vec4::new(1.0, 1.0, 1.0, 0.0), Vec4::ONE),
        };
        FbPost {
            exposure: Vec4::new(tonemap.method as f32, tonemap.middle_gray, tonemap.min_exposure, tonemap.max_exposure),
            adapt: Vec4::new(tonemap.adjust_time, 0.0, fixed_exposure().unwrap_or(0.0), 0.0),
            vignette,
            vignette_color,
            brightness: Vec4::ZERO,
            bloom_scale: tonemap.bloom_scale.extend(0.0),
            passthrough: Vec4::X * crate::lighting::DebugView::from_env().map_or(0.0, |_| 1.0),
        }
        .with_brightness(DEFAULT_BRIGHTNESS)
    }
}

/// The game's film grain texture (`systems/postprocess/filmgrainnoise`).
#[derive(Resource, Clone, bevy::render::extract_resource::ExtractResource)]
#[extract_app(RenderApp)]
pub struct FilmGrain(pub Handle<Image>);

pub struct FbPostPlugin;

/// Post passes ordered after this see the tonemapped (display-referred) frame.
#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub struct Tonemapped;

impl Plugin for FbPostPlugin {
    fn build(&self, app: &mut App) {
        bevy::asset::embedded_asset!(app, "fb_post.wesl");
        app.add_plugins((UniformComponentPlugin::<FbPost>::default(), bevy::render::extract_resource::ExtractResourcePlugin::<FilmGrain>::default()))
            .add_systems(PostUpdate, frame_time);
        let Some(render_app) = app.get_sub_app_mut(RenderApp) else { return };
        render_app
            .add_systems(ExtractSchedule, extract)
            .add_systems(RenderStartup, init_pipeline)
            .add_systems(Render, prepare.in_set(RenderSystems::Prepare))
            .add_systems(Core3d, (measure, tonemap.in_set(Tonemapped)).chain().in_set(Core3dSystems::PostProcess));
    }
}

fn frame_time(time: Res<Time>, mut posts: Query<&mut FbPost>) {
    for mut post in &mut posts {
        post.adapt.y = time.delta_secs();
    }
}

fn extract(mut commands: Commands, cameras: Extract<Query<(RenderEntity, &FbPost)>>) {
    for (entity, post) in &cameras {
        commands.entity(entity).insert(*post);
    }
}

#[derive(Resource)]
struct FbPostPipeline {
    measure_layout: BindGroupLayoutDescriptor,
    tonemap_layout: BindGroupLayoutDescriptor,
    sampler: Sampler,
    /// Stands in for the bloom until its chain has run.
    no_bloom: bevy::render::render_resource::TextureView,
    measure: CachedComputePipelineId,
    adapt: CachedComputePipelineId,
    shader: Handle<Shader>,
    vertex: FullscreenShader,
    tonemap: HashMap<TextureFormat, CachedRenderPipelineId>,
}

/// Per-view GPU state: per-workgroup log-luminance sums and the adapted exposure.
#[derive(Component)]
struct FbPostBuffers {
    sums: Buffer,
    state: Buffer,
    tonemap: CachedRenderPipelineId,
}

/// Workgroups of the measuring pass; `fb_post.wesl` sums exactly this many partial results.
const GROUPS: u64 = 256;

fn init_pipeline(
    mut commands: Commands,
    device: Res<RenderDevice>,
    assets: Res<AssetServer>,
    vertex: Res<FullscreenShader>,
    cache: Res<PipelineCache>,
) {
    let state_size = NonZero::new(8).unwrap();
    let measure_layout = BindGroupLayoutDescriptor::new(
        "fb_post_measure_layout",
        &BindGroupLayoutEntries::sequential(
            ShaderStages::COMPUTE,
            (
                texture_2d(TextureSampleType::Float { filterable: true }),
                sampler(SamplerBindingType::Filtering),
                uniform_buffer::<FbPost>(true),
                storage_buffer_sized(false, NonZero::new(GROUPS * 8)),
                storage_buffer_sized(false, Some(state_size)),
            ),
        ),
    );
    let tonemap_layout = BindGroupLayoutDescriptor::new(
        "fb_post_tonemap_layout",
        &BindGroupLayoutEntries::sequential(
            ShaderStages::FRAGMENT,
            (
                texture_2d(TextureSampleType::Float { filterable: true }),
                sampler(SamplerBindingType::Filtering),
                uniform_buffer::<FbPost>(true),
                storage_buffer_read_only_sized(false, Some(state_size)),
                texture_2d(TextureSampleType::Float { filterable: true }),
                texture_2d(TextureSampleType::Float { filterable: true }),
            ),
        ),
    );
    let shader: Handle<Shader> = match ShaderRef::from("embedded://cnc_assets/fb_post.wesl") {
        ShaderRef::Path(path) => assets.load(path),
        _ => unreachable!("embedded shader path"),
    };
    let compute = |entry: &'static str| {
        cache.queue_compute_pipeline(ComputePipelineDescriptor {
            label: Some(format!("fb_post_{entry}").into()),
            layout: vec![measure_layout.clone()],
            shader: shader.clone(),
            shader_defs: vec!["MEASURE".into()],
            entry_point: Some(entry.into()),
            ..default()
        })
    };
    let (measure, adapt) = (compute("measure"), compute("adapt"));
    let no_bloom = device
        .create_texture(&bevy::render::render_resource::TextureDescriptor {
            label: Some("fb_post_no_bloom"),
            size: bevy::render::render_resource::Extent3d { width: 1, height: 1, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: bevy::render::render_resource::TextureDimension::D2,
            format: TextureFormat::Rgba16Float,
            usage: bevy::render::render_resource::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
        })
        .create_view(&default());
    commands.insert_resource(FbPostPipeline {
        no_bloom,
        measure_layout,
        tonemap_layout,
        sampler: device.create_sampler(&SamplerDescriptor { mag_filter: FilterMode::Linear, min_filter: FilterMode::Linear, ..default() }),
        measure,
        adapt,
        shader,
        vertex: vertex.clone(),
        tonemap: HashMap::new(),
    });
}

fn prepare(
    mut commands: Commands,
    device: Res<RenderDevice>,
    cache: Res<PipelineCache>,
    pipeline: Option<ResMut<FbPostPipeline>>,
    views: Query<(Entity, &ExtractedView, Option<&FbPostBuffers>), With<FbPost>>,
) {
    let Some(mut pipeline) = pipeline else { return };
    let pipeline = &mut *pipeline;
    for (entity, view, buffers) in &views {
        let format = view.target_format;
        let tonemap = *pipeline.tonemap.entry(format).or_insert_with(|| {
            cache.queue_render_pipeline(RenderPipelineDescriptor {
                label: Some("fb_post_tonemap".into()),
                layout: vec![pipeline.tonemap_layout.clone()],
                vertex: pipeline.vertex.to_vertex_state(),
                fragment: Some(FragmentState {
                    shader: pipeline.shader.clone(),
                    entry_point: Some("tonemap".into()),
                    targets: vec![Some(ColorTargetState { format, blend: None, write_mask: ColorWrites::ALL })],
                    ..default()
                }),
                ..default()
            })
        });
        match buffers {
            Some(b) if b.tonemap == tonemap => {}
            Some(b) => {
                commands.entity(entity).insert(FbPostBuffers { sums: b.sums.clone(), state: b.state.clone(), tonemap });
            }
            None => {
                let buffer = |label, size: u64| {
                    device.create_buffer_with_data(&BufferInitDescriptor {
                        label: Some(label),
                        contents: &vec![0u8; size as usize],
                        usage: BufferUsages::STORAGE,
                    })
                };
                commands.entity(entity).insert(FbPostBuffers {
                    sums: buffer("fb_post_sums", GROUPS * 8),
                    state: buffer("fb_post_state", 8),
                    tonemap,
                });
            }
        }
    }
}

fn measure(
    view: ViewQuery<(&ViewTarget, &FbPostBuffers, &DynamicUniformIndex<FbPost>)>,
    cache: Res<PipelineCache>,
    pipeline: Option<Res<FbPostPipeline>>,
    uniforms: Res<ComponentUniforms<FbPost>>,
    device: Res<RenderDevice>,
    mut ctx: RenderContext,
) {
    let (target, buffers, index) = view.into_inner();
    let Some(pipeline) = pipeline else { return };
    let (Some(measure), Some(adapt), Some(binding)) =
        (cache.get_compute_pipeline(pipeline.measure), cache.get_compute_pipeline(pipeline.adapt), uniforms.uniforms().binding())
    else {
        return;
    };
    let bind_group = device.create_bind_group(
        "fb_post_measure",
        &cache.get_bind_group_layout(&pipeline.measure_layout),
        &BindGroupEntries::sequential((
            target.main_texture_view(),
            &pipeline.sampler,
            binding,
            buffers.sums.as_entire_binding(),
            buffers.state.as_entire_binding(),
        )),
    );
    let mut pass = ctx.command_encoder().begin_compute_pass(&ComputePassDescriptor { label: Some("fb_post_measure"), timestamp_writes: None });
    pass.set_bind_group(0, &bind_group, &[index.index()]);
    pass.set_pipeline(measure);
    pass.dispatch_workgroups(16, 16, 1);
    pass.set_pipeline(adapt);
    pass.dispatch_workgroups(1, 1, 1);
}

fn tonemap(
    view: ViewQuery<(&ViewTarget, &FbPostBuffers, &DynamicUniformIndex<FbPost>, Option<&crate::fb_bloom::FbBloomTexture>)>,
    cache: Res<PipelineCache>,
    pipeline: Option<Res<FbPostPipeline>>,
    uniforms: Res<ComponentUniforms<FbPost>>,
    grain: Option<Res<FilmGrain>>,
    images: Res<bevy::render::render_asset::RenderAssets<bevy::render::texture::GpuImage>>,
    device: Res<RenderDevice>,
    mut ctx: RenderContext,
) {
    let (target, buffers, index, bloom) = view.into_inner();
    let Some(pipeline) = pipeline else { return };
    let bloom = bloom.map_or(&pipeline.no_bloom, |b| &b.0.default_view);
    let grain = grain.and_then(|g| images.get(&g.0)).map_or(&pipeline.no_bloom, |g| &g.texture_view);
    let (Some(render_pipeline), Some(binding)) = (cache.get_render_pipeline(buffers.tonemap), uniforms.uniforms().binding()) else {
        return;
    };
    let post = target.post_process_write();
    let bind_group = device.create_bind_group(
        "fb_post_tonemap",
        &cache.get_bind_group_layout(&pipeline.tonemap_layout),
        &BindGroupEntries::sequential((post.source, &pipeline.sampler, binding, buffers.state.as_entire_binding(), bloom, grain)),
    );
    let mut pass = ctx.command_encoder().begin_render_pass(&RenderPassDescriptor {
        label: Some("fb_post_tonemap"),
        color_attachments: &[Some(RenderPassColorAttachment {
            view: post.destination,
            depth_slice: None,
            resolve_target: None,
            ops: Operations::default(),
        })],
        depth_stencil_attachment: None,
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    });
    pass.set_pipeline(render_pipeline);
    pass.set_bind_group(0, &bind_group, &[index.index()]);
    pass.draw(0..3, 0..1);
}

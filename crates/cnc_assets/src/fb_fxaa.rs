//! The game's anti-aliasing: FXAA 3.11 (`fb_fxaa.wesl`), the last pass before the UI, with the
//! search steps of the preset's shader (`PostProcessAAMode_FxaaMedium`: quality=1,
//! `FxaaHigh`: quality=2; see [`search_steps`]). Constants from captured frames:
//! `fxaaQualitySubpix` 0.75, `fxaaQualityEdgeThreshold` 0.166, `fxaaQualityEdgeThresholdMin`
//! 0.0833.
//!
//! The game runs it on its 8-bit tonemapped target, which holds display values with the luma in
//! alpha; an encode pass rebuilds that target from our frame (linear values for Bevy's sRGB
//! output), FXAA reads it and writes the frame back linear.

use std::num::NonZero;

use bevy::core_pipeline::tonemapping::tonemapping;
use bevy::core_pipeline::{Core3d, Core3dSystems, FullscreenShader};
use bevy::prelude::*;
use bevy::render::render_resource::binding_types::{sampler, texture_2d, uniform_buffer_sized};
use bevy::render::render_resource::{
    BindGroupEntries, BindGroupLayoutDescriptor, BindGroupLayoutEntries, BufferInitDescriptor, BufferUsages, CachedRenderPipelineId,
    ColorTargetState, ColorWrites, Extent3d, FilterMode, FragmentState, LoadOp, Operations, PipelineCache, RenderPassColorAttachment,
    RenderPassDescriptor, RenderPipeline, RenderPipelineDescriptor, Sampler, SamplerBindingType, SamplerDescriptor, ShaderStages, StoreOp,
    TextureDescriptor, TextureDimension, TextureFormat, TextureSampleType, TextureUsages, TextureView,
};
use bevy::render::renderer::{RenderContext, RenderDevice, ViewQuery};
use bevy::render::texture::{CachedTexture, TextureCache};
use bevy::render::view::{ExtractedView, ViewTarget};
use bevy::render::{Render, RenderApp, RenderStartup, RenderSystems};
use bevy::shader::ShaderRef;

use crate::fb_post::FbPost;
use crate::quality::Quality;

const SUBPIX: f32 = 0.75;
const EDGE_THRESHOLD: f32 = 0.166;
const EDGE_THRESHOLD_MIN: f32 = 0.0833;

/// The searches' step lengths in texels after the first one-texel step, as each shader's
/// disassembly has them: quality=1 (the medium preset) and quality=2 (high), for the
/// [`Quality::from_env`] preset.
pub fn search_steps() -> &'static [f32] {
    if Quality::from_env() <= Quality::Medium { &[1.5, 2.0, 4.0, 12.0] } else { &[1.5, 2.0, 2.0, 2.0, 8.0] }
}

pub struct FbFxaaPlugin;

impl Plugin for FbFxaaPlugin {
    fn build(&self, app: &mut App) {
        bevy::asset::embedded_asset!(app, "fb_fxaa.wesl");
        let Some(render_app) = app.get_sub_app_mut(RenderApp) else { return };
        render_app
            .add_systems(RenderStartup, init_pipeline)
            .add_systems(Render, prepare.in_set(RenderSystems::PrepareResources))
            .add_systems(Core3d, fxaa.in_set(Core3dSystems::PostProcess).after(tonemapping));
    }
}

#[derive(Resource)]
struct FxaaPipeline {
    layout: BindGroupLayoutDescriptor,
    sampler: Sampler,
    encode: CachedRenderPipelineId,
    fxaa: Vec<(TextureFormat, CachedRenderPipelineId)>,
    shader: Handle<Shader>,
    vertex: FullscreenShader,
}

/// The rebuilt 8-bit tonemap target of a view.
#[derive(Component)]
struct Encoded(CachedTexture);

const UNIFORM_BYTES: u64 = 64;

fn descriptor(
    p_layout: &BindGroupLayoutDescriptor,
    shader: &Handle<Shader>,
    vertex: &FullscreenShader,
    entry: &str,
    format: TextureFormat,
) -> RenderPipelineDescriptor {
    RenderPipelineDescriptor {
        label: Some(format!("fb_fxaa_{entry}").into()),
        layout: vec![p_layout.clone()],
        vertex: vertex.to_vertex_state(),
        fragment: Some(FragmentState {
            shader: shader.clone(),
            entry_point: Some(entry.to_owned().into()),
            targets: vec![Some(ColorTargetState { format, blend: None, write_mask: ColorWrites::ALL })],
            ..default()
        }),
        ..default()
    }
}

fn init_pipeline(
    mut commands: Commands,
    device: Res<RenderDevice>,
    assets: Res<AssetServer>,
    vertex: Res<FullscreenShader>,
    cache: Res<PipelineCache>,
) {
    let layout = BindGroupLayoutDescriptor::new(
        "fb_fxaa_layout",
        &BindGroupLayoutEntries::sequential(
            ShaderStages::FRAGMENT,
            (
                texture_2d(TextureSampleType::Float { filterable: true }),
                sampler(SamplerBindingType::Filtering),
                uniform_buffer_sized(false, NonZero::new(UNIFORM_BYTES)),
            ),
        ),
    );
    let shader: Handle<Shader> = match ShaderRef::from("embedded://cnc_assets/fb_fxaa.wesl") {
        ShaderRef::Path(path) => assets.load(path),
        _ => unreachable!("embedded shader path"),
    };
    let encode = cache.queue_render_pipeline(descriptor(&layout, &shader, &vertex, "encode", TextureFormat::Rgba8Unorm));
    commands.insert_resource(FxaaPipeline {
        sampler: device.create_sampler(&SamplerDescriptor { mag_filter: FilterMode::Linear, min_filter: FilterMode::Linear, ..default() }),
        encode,
        fxaa: Vec::new(),
        shader,
        vertex: vertex.clone(),
        layout,
    });
}

fn prepare(
    mut commands: Commands,
    mut textures: ResMut<TextureCache>,
    device: Res<RenderDevice>,
    cache: Res<PipelineCache>,
    pipeline: Option<ResMut<FxaaPipeline>>,
    views: Query<(Entity, &ExtractedView), With<FbPost>>,
) {
    let Some(mut pipeline) = pipeline else { return };
    for (entity, view) in &views {
        let format = view.target_format;
        if !pipeline.fxaa.iter().any(|(f, _)| *f == format) {
            let id = cache.queue_render_pipeline(descriptor(&pipeline.layout, &pipeline.shader, &pipeline.vertex, "fxaa", format));
            pipeline.fxaa.push((format, id));
        }
        let size = view.viewport.zw();
        let texture = textures.get(
            &device,
            TextureDescriptor {
                label: Some("fb_fxaa_encoded"),
                size: Extent3d { width: size.x, height: size.y, depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: TextureDimension::D2,
                format: TextureFormat::Rgba8Unorm,
                usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            },
        );
        commands.entity(entity).insert(Encoded(texture));
    }
}

fn fxaa(
    view: ViewQuery<(&ViewTarget, &ExtractedView, &Encoded, &FbPost)>,
    pipeline: Option<Res<FxaaPipeline>>,
    cache: Res<PipelineCache>,
    device: Res<RenderDevice>,
    mut ctx: RenderContext,
) {
    let (target, extracted, encoded, post) = view.into_inner();
    if post.passthrough() {
        return;
    }
    let Some(pipeline) = pipeline else { return };
    let Some(&(_, fxaa_id)) = pipeline.fxaa.iter().find(|(f, _)| *f == extracted.target_format) else { return };
    let (Some(encode), Some(fxaa)) = (cache.get_render_pipeline(pipeline.encode), cache.get_render_pipeline(fxaa_id)) else { return };
    let size = extracted.viewport.zw().as_vec2();
    let steps = search_steps();
    let mut values = vec![1.0 / size.x, 1.0 / size.y, SUBPIX, 0.0, EDGE_THRESHOLD, EDGE_THRESHOLD_MIN, steps.len() as f32, 0.0];
    values.extend(steps);
    values.resize(16, 0.0);
    let bytes: Vec<u8> = values.iter().flat_map(|f| f.to_le_bytes()).collect();
    let params =
        device.create_buffer_with_data(&BufferInitDescriptor { label: Some("fb_fxaa_params"), contents: &bytes, usage: BufferUsages::UNIFORM });
    let layout = cache.get_bind_group_layout(&pipeline.layout);
    let post = target.post_process_write();
    let mut pass = |source: &TextureView, dest: &TextureView, render: &RenderPipeline| {
        let group =
            device.create_bind_group("fb_fxaa", &layout, &BindGroupEntries::sequential((source, &pipeline.sampler, params.as_entire_binding())));
        let mut p = ctx.command_encoder().begin_render_pass(&RenderPassDescriptor {
            label: Some("fb_fxaa"),
            color_attachments: &[Some(RenderPassColorAttachment {
                view: dest,
                depth_slice: None,
                resolve_target: None,
                ops: Operations { load: LoadOp::Clear(Default::default()), store: StoreOp::Store },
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
    pass(post.source, &encoded.0.default_view, encode);
    pass(&encoded.0.default_view, post.destination, fxaa);
}

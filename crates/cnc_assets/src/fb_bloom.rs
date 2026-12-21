//! The game's bloom (the post-process chain of a captured frame, `systems/shaderprogramdb`).
//!
//! The whole HDR frame, no threshold: `Dx11/Tex2d` copies it to half size scaled by 1/6, then
//! halves it down to 20×11 (bilinear taps at the target's pixel centres; 1280×720 gives 640×360,
//! 320×180, 160×90, 80×45, 40×22, 20×11). From the smallest level up, each level is blurred by
//! `Dx11/SeperableFilter size=15 bilinear=1` horizontally then vertically ([`blur_taps`]; its
//! sampler's border is black, so energy leaks out at the edges) and added (`One`, `One`) onto the
//! next larger level, which is blurred in turn. The 640×360 result is the bloom the tonemap adds,
//! times the level's `BloomScale` (see `fb_post`). Run on a captured frame's HDR scene, this chain
//! gives the captured bloom to 0.2%.

use std::num::NonZero;

use bevy::core_pipeline::{Core3d, Core3dSystems, FullscreenShader};
use bevy::prelude::*;
use bevy::render::render_resource::binding_types::{sampler, texture_2d, uniform_buffer_sized};
use bevy::render::render_resource::{
    BindGroupEntries, BindGroupLayoutDescriptor, BindGroupLayoutEntries, BlendComponent, BlendFactor, BlendOperation, BlendState, Buffer,
    BufferInitDescriptor, BufferUsages, CachedRenderPipelineId, ColorTargetState, ColorWrites, Extent3d, FilterMode, FragmentState, LoadOp,
    Operations, PipelineCache, RenderPassColorAttachment, RenderPassDescriptor, RenderPipelineDescriptor, Sampler, SamplerBindingType,
    SamplerDescriptor, ShaderStages, StoreOp, TextureDescriptor, TextureDimension, TextureFormat, TextureSampleType, TextureUsages, TextureView,
};
use bevy::render::renderer::{RenderContext, RenderDevice, ViewQuery};
use bevy::render::texture::{CachedTexture, TextureCache};
use bevy::render::view::{ExtractedView, ViewTarget};
use bevy::render::{Render, RenderApp, RenderStartup, RenderSystems};
use bevy::shader::ShaderRef;

use crate::fb_post::FbPost;

/// Halvings from the frame to the smallest bloom level.
pub const LEVELS: usize = 6;
/// The first copy's scale: the six levels' sum comes back at the frame's brightness.
const FIRST_SCALE: f32 = 1.0 / 6.0;
const BLUR_SIGMA: f32 = 3.0;
const BLUR_RADIUS: i32 = 7;

/// A Gaussian of `sigma` texels over the taps −`radius` … `radius`, normalised over them.
pub fn gaussian(sigma: f32, radius: i32) -> Vec<f32> {
    let w: Vec<f32> = (-radius..=radius).map(|k| (-(k * k) as f32 / (2.0 * sigma * sigma)).exp()).collect();
    let total: f32 = w.iter().sum();
    w.into_iter().map(|x| x / total).collect()
}

/// Discrete taps (starting at offset −radius) folded into bilinear ones as the game's
/// `SeperableFilter bilinear=1` takes them: neighbouring pairs from the first, each sampled at its
/// weighted centre, the last tap alone. Returns (offset in texels, weight).
pub fn fold(weights: &[f32]) -> Vec<(f32, f32)> {
    let radius = (weights.len() / 2) as f32;
    let mut taps: Vec<(f32, f32)> = weights
        .chunks_exact(2)
        .enumerate()
        .map(|(i, pair)| {
            let a = 2.0 * i as f32 - radius;
            let w = pair[0] + pair[1];
            (a + pair[1] / w, w)
        })
        .collect();
    if weights.len() % 2 == 1 {
        taps.push((radius, weights[weights.len() - 1]));
    }
    taps
}

/// The bloom blur's eight bilinear taps as (offset in texels, weight): a 15-tap Gaussian of
/// σ = 3 texels, [`fold`]ed.
pub fn blur_taps() -> [(f32, f32); 8] {
    fold(&gaussian(BLUR_SIGMA, BLUR_RADIUS)).try_into().expect("15 taps fold into 8")
}

/// The bloom level sizes for a frame size.
pub fn level_sizes(frame: UVec2) -> [UVec2; LEVELS] {
    let mut size = frame;
    std::array::from_fn(|_| {
        size = (size / 2).max(UVec2::ONE);
        size
    })
}

/// The finished bloom of a view (the largest level), for the tonemap.
#[derive(Component)]
pub struct FbBloomTexture(pub CachedTexture);

#[derive(Component)]
struct BloomLevels {
    levels: Vec<CachedTexture>,
    temps: Vec<CachedTexture>,
}

pub struct FbBloomPlugin;

impl Plugin for FbBloomPlugin {
    fn build(&self, app: &mut App) {
        bevy::asset::embedded_asset!(app, "fb_bloom.wesl");
        let Some(render_app) = app.get_sub_app_mut(RenderApp) else { return };
        render_app
            .add_systems(RenderStartup, init_pipeline)
            .add_systems(Render, prepare.in_set(RenderSystems::PrepareResources))
            .add_systems(Core3d, bloom.in_set(Core3dSystems::PostProcess).before(crate::fb_post::Tonemapped));
    }
}

#[derive(Resource)]
struct BloomPipeline {
    layout: BindGroupLayoutDescriptor,
    sampler: Sampler,
    copy: CachedRenderPipelineId,
    add: CachedRenderPipelineId,
    blur: CachedRenderPipelineId,
}

const FORMAT: TextureFormat = TextureFormat::Rgba16Float;
/// Uniform: eight (offset, weight) pairs, then the texel step and the copy scale.
const UNIFORM_BYTES: u64 = 4 * 16 + 16;

fn init_pipeline(
    mut commands: Commands,
    device: Res<RenderDevice>,
    assets: Res<AssetServer>,
    vertex: Res<FullscreenShader>,
    cache: Res<PipelineCache>,
) {
    let layout = BindGroupLayoutDescriptor::new(
        "fb_bloom_layout",
        &BindGroupLayoutEntries::sequential(
            ShaderStages::FRAGMENT,
            (
                texture_2d(TextureSampleType::Float { filterable: true }),
                sampler(SamplerBindingType::Filtering),
                uniform_buffer_sized(false, NonZero::new(UNIFORM_BYTES)),
            ),
        ),
    );
    let shader: Handle<Shader> = match ShaderRef::from("embedded://cnc_assets/fb_bloom.wesl") {
        ShaderRef::Path(path) => assets.load(path),
        _ => unreachable!("embedded shader path"),
    };
    let pipeline = |entry: &'static str, blend: Option<BlendState>| {
        cache.queue_render_pipeline(RenderPipelineDescriptor {
            label: Some(format!("fb_bloom_{entry}").into()),
            layout: vec![layout.clone()],
            vertex: vertex.to_vertex_state(),
            fragment: Some(FragmentState {
                shader: shader.clone(),
                entry_point: Some(entry.into()),
                targets: vec![Some(ColorTargetState { format: FORMAT, blend, write_mask: ColorWrites::ALL })],
                ..default()
            }),
            ..default()
        })
    };
    let add = BlendState {
        color: BlendComponent { src_factor: BlendFactor::One, dst_factor: BlendFactor::One, operation: BlendOperation::Add },
        alpha: BlendComponent { src_factor: BlendFactor::One, dst_factor: BlendFactor::Zero, operation: BlendOperation::Add },
    };
    commands.insert_resource(BloomPipeline {
        sampler: device.create_sampler(&SamplerDescriptor { mag_filter: FilterMode::Linear, min_filter: FilterMode::Linear, ..default() }),
        copy: pipeline("copy", None),
        add: pipeline("copy", Some(add)),
        blur: pipeline("blur", None),
        layout,
    });
}

fn prepare(mut commands: Commands, mut cache: ResMut<TextureCache>, device: Res<RenderDevice>, views: Query<(Entity, &ExtractedView), With<FbPost>>) {
    for (entity, view) in &views {
        let sizes = level_sizes(view.viewport.zw());
        let mut texture = |label: &'static str, size: UVec2| {
            cache.get(
                &device,
                TextureDescriptor {
                    label: Some(label),
                    size: Extent3d { width: size.x, height: size.y, depth_or_array_layers: 1 },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: TextureDimension::D2,
                    format: FORMAT,
                    usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::TEXTURE_BINDING,
                    view_formats: &[],
                },
            )
        };
        let levels: Vec<_> = sizes.iter().map(|&s| texture("fb_bloom_level", s)).collect();
        let temps: Vec<_> = sizes.iter().map(|&s| texture("fb_bloom_temp", s)).collect();
        commands.entity(entity).insert((FbBloomTexture(levels[0].clone()), BloomLevels { levels, temps }));
    }
}

fn uniform(device: &RenderDevice, taps: &[(f32, f32); 8], step: Vec2, scale: f32) -> Buffer {
    let mut bytes: Vec<u8> = taps.iter().flat_map(|&(o, w)| [o, w]).flat_map(f32::to_le_bytes).collect();
    bytes.extend([step.x, step.y, scale, 0.0].iter().flat_map(|f| f.to_le_bytes()));
    device.create_buffer_with_data(&BufferInitDescriptor { label: Some("fb_bloom_params"), contents: &bytes, usage: BufferUsages::UNIFORM })
}

fn bloom(
    view: ViewQuery<(&ViewTarget, &BloomLevels)>,
    pipeline: Option<Res<BloomPipeline>>,
    cache: Res<PipelineCache>,
    device: Res<RenderDevice>,
    mut ctx: RenderContext,
) {
    let (target, levels) = view.into_inner();
    let Some(pipeline) = pipeline else { return };
    let (Some(copy), Some(add), Some(blur)) =
        (cache.get_render_pipeline(pipeline.copy), cache.get_render_pipeline(pipeline.add), cache.get_render_pipeline(pipeline.blur))
    else {
        return;
    };
    let layout = cache.get_bind_group_layout(&pipeline.layout);
    let taps = blur_taps();
    let none = [(0.0, 0.0); 8];
    let mut pass = |source: &TextureView, dest: &TextureView, render: &bevy::render::render_resource::RenderPipeline, params: Buffer, clear: bool| {
        let group =
            device.create_bind_group("fb_bloom", &layout, &BindGroupEntries::sequential((source, &pipeline.sampler, params.as_entire_binding())));
        let load = if clear { LoadOp::Clear(Default::default()) } else { LoadOp::Load };
        let mut p = ctx.command_encoder().begin_render_pass(&RenderPassDescriptor {
            label: Some("fb_bloom"),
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
    let texel = |t: &CachedTexture| Vec2::ONE / Vec2::new(t.texture.width() as f32, t.texture.height() as f32);

    pass(target.main_texture_view(), &levels.levels[0].default_view, copy, uniform(&device, &none, Vec2::ZERO, FIRST_SCALE), true);
    for i in 1..LEVELS {
        pass(&levels.levels[i - 1].default_view, &levels.levels[i].default_view, copy, uniform(&device, &none, Vec2::ZERO, 1.0), true);
    }
    for i in (0..LEVELS).rev() {
        if i + 1 < LEVELS {
            pass(&levels.levels[i + 1].default_view, &levels.levels[i].default_view, add, uniform(&device, &none, Vec2::ZERO, 1.0), false);
        }
        let step = texel(&levels.levels[i]);
        pass(&levels.levels[i].default_view, &levels.temps[i].default_view, blur, uniform(&device, &taps, Vec2::new(step.x, 0.0), 1.0), true);
        pass(&levels.temps[i].default_view, &levels.levels[i].default_view, blur, uniform(&device, &taps, Vec2::new(0.0, step.y), 1.0), true);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blur_taps_are_the_captured_kernel() {
        // `seperableKernelWeights` of the horizontal blur at 20×11 in a frame of the game
        // (offsets in uv, 1/20 per texel), and its last tap: seven texels, weight 0.00884695.
        let captured = [
            (-0.316345, 0.0270629),
            (-0.218877, 0.0888974),
            (-0.12155, 0.189416),
            (-0.0243057, 0.261923),
            (0.0729215, 0.235103),
            (0.170199, 0.136973),
            (0.26759, 0.0517783),
            (0.35, 0.00884695),
        ];
        for ((offset, weight), (co, cw)) in blur_taps().into_iter().zip(captured) {
            assert!((offset / 20.0 - co).abs() < 2e-5, "offset {} vs {co}", offset / 20.0);
            assert!((weight - cw).abs() < 2e-5, "weight {weight} vs {cw}");
        }
    }

    #[test]
    fn levels_halve_down_to_the_captured_sizes() {
        let sizes = level_sizes(UVec2::new(1280, 720));
        let expected = [(640, 360), (320, 180), (160, 90), (80, 45), (40, 22), (20, 11)].map(|(x, y)| UVec2::new(x, y));
        assert_eq!(sizes, expected);
    }
}

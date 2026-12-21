//! The fog of war as the local player sees it: the shroud drawn as a post pass (world position
//! from depth → fog texture), enemy structures left as ghosts while out of sight, and (see
//! `visibility`) enemies hidden where the player can't see. What each player sees is the
//! simulation's (`cnc_sim::fog`).

use std::collections::HashMap;

use bevy::asset::{RenderAssetUsages, embedded_asset};
use bevy::core_pipeline::prepass::{DepthPrepass, ViewPrepassTextures};
use bevy::core_pipeline::tonemapping::tonemapping;
use bevy::core_pipeline::{Core3d, Core3dSystems, FullscreenShader};
use bevy::mesh::skinning::SkinnedMeshInverseBindposes;
use bevy::prelude::*;
use bevy::render::extract_component::{ComponentUniforms, DynamicUniformIndex, UniformComponentPlugin};
use bevy::render::render_asset::RenderAssets;
use bevy::render::render_resource::binding_types::{sampler, texture_2d, texture_depth_2d, uniform_buffer};
use bevy::render::render_resource::{
    BindGroupEntries, BindGroupLayoutDescriptor, BindGroupLayoutEntries, CachedRenderPipelineId, ColorTargetState, ColorWrites, Extent3d, FilterMode,
    FragmentState, Operations, PipelineCache, RenderPassColorAttachment, RenderPassDescriptor, RenderPipelineDescriptor, Sampler, SamplerBindingType,
    SamplerDescriptor, ShaderStages, ShaderType, TextureDimension, TextureFormat, TextureSampleType,
};
use bevy::render::renderer::{RenderContext, RenderDevice, ViewQuery};
use bevy::render::sync_world::RenderEntity;
use bevy::render::texture::GpuImage;
use bevy::render::view::{ExtractedView, ViewTarget};
use bevy::render::{Extract, ExtractSchedule, Render, RenderApp, RenderStartup, RenderSystems};
use bevy::shader::ShaderRef;
use bevy::transform::TransformSystems;

use super::client::PLAYER;
use super::models::{ModelLibrary, spawn_model};
use super::players::{PlayerId, Players};
use super::units::{Health, Structure, Unit};
use super::{GameData, ViewStep};
pub use cnc_sim::fog::*;

/// Fog texture values: visible, explored, never seen.
const TEX_VISIBLE: u8 = 255;
const TEX_EXPLORED: u8 = 115;

/// An enemy structure the player has seen, with its health when last seen.
#[derive(Component)]
pub struct Seen {
    health: f32,
}

/// The last-known image of an enemy structure while it's out of sight: a static copy of its
/// model where it stood, with the health it had then. It disappears when the spot is seen again.
#[derive(Component)]
pub struct Ghost {
    pub health: f32,
    pub height: f32,
    pub radius: f32,
}

/// Links a hidden enemy structure to its ghost.
#[derive(Component)]
pub struct HasGhost(pub Entity);

/// Per-camera data for the shroud pass.
#[derive(Component, Clone, Copy, ShaderType, Default)]
pub struct FogSettings {
    world_from_clip: Mat4,
    area: Vec4,
    shade: Vec4,
}

/// The player's fog texture, extracted to the render world.
#[derive(Resource, Clone)]
struct FogImage(Handle<Image>);

pub fn plugin(app: &mut App) {
    embedded_asset!(app, "fog.wesl");
    app.add_systems(Startup, setup_shroud.after(cnc_sim::fog::setup))
        .add_systems(Update, (shade, track_ghosts, clear_ghosts).chain().in_set(ViewStep::React))
        .add_systems(Update, (ghost_bars, peek_enemy_base).in_set(ViewStep::Presentation))
        .add_systems(Update, attach_camera)
        .add_systems(PostUpdate, update_settings.after(TransformSystems::Propagate))
        .add_plugins(UniformComponentPlugin::<FogSettings>::default());
    let Some(render_app) = app.get_sub_app_mut(RenderApp) else { return };
    render_app
        .add_systems(ExtractSchedule, extract)
        .add_systems(RenderStartup, init_pipeline)
        .add_systems(Render, prepare_pipelines.in_set(RenderSystems::Prepare))
        .add_systems(Core3d, fog_pass.in_set(Core3dSystems::PostProcess).after(crate::fb_post::Tonemapped).before(tonemapping));
}

/// The local player's fog texture, the vision update it shows.
#[derive(Resource)]
struct Shroud {
    image: Handle<Image>,
    shown: Option<u64>,
}

fn setup_shroud(mut commands: Commands, mut images: ResMut<Assets<Image>>, fog: Res<Fog>) {
    let (.., width, height) = fog.grid();
    let mut image = Image::new(
        Extent3d { width: width as u32, height: height as u32, depth_or_array_layers: 1 },
        TextureDimension::D2,
        vec![0; width * height],
        TextureFormat::R8Unorm,
        RenderAssetUsages::RENDER_WORLD | RenderAssetUsages::MAIN_WORLD,
    );
    // Bilinear filtering softens the 4 m cells into smooth shroud edges.
    image.sampler = bevy::image::ImageSampler::linear();
    let image = images.add(image);
    commands.insert_resource(Shroud { image: image.clone(), shown: None });
    commands.insert_resource(FogImage(image));
}

/// Draws what the local player sees into the fog texture whenever vision has been updated.
fn shade(fog: Res<Fog>, mut shroud: ResMut<Shroud>, mut images: ResMut<Assets<Image>>) {
    if fog.disabled() || shroud.shown == Some(fog.updates()) {
        return;
    }
    shroud.shown = Some(fog.updates());
    let (.., width, height) = fog.grid();
    let raw: Vec<f32> = fog.cells(PLAYER).map(|(v, e)| if v { TEX_VISIBLE } else if e { TEX_EXPLORED } else { 0 } as f32).collect();
    let pixels = blur(&raw, width, height).into_iter().map(|v| v as u8).collect();
    if let Some(mut image) = images.get_mut(&shroud.image) {
        image.data = Some(pixels);
    }
}

/// Separable box blur (radius 2 cells) so the shroud edge doesn't show the 4 m grid.
fn blur(src: &[f32], w: usize, h: usize) -> Vec<f32> {
    const R: isize = 2;
    let pass = |src: &[f32], horizontal: bool| -> Vec<f32> {
        let mut out = vec![0.0; src.len()];
        for y in 0..h {
            for x in 0..w {
                let (mut sum, mut n) = (0.0, 0.0);
                for d in -R..=R {
                    let (sx, sy) = if horizontal { (x as isize + d, y as isize) } else { (x as isize, y as isize + d) };
                    if sx >= 0 && sy >= 0 && (sx as usize) < w && (sy as usize) < h {
                        sum += src[sy as usize * w + sx as usize];
                        n += 1.0;
                    }
                }
                out[y * w + x] = sum / n;
            }
        }
        out
    };
    pass(&pass(src, true), false)
}

/// Enemy structures leave a ghost (their model as last seen) when they drop out of the local
/// player's sight.
#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn track_ghosts(
    mut commands: Commands,
    fog: Res<Fog>,
    players: Res<Players>,
    data: Res<GameData>,
    library: Option<Res<ModelLibrary>>,
    mut bindposes: ResMut<Assets<SkinnedMeshInverseBindposes>>,
    units: Query<(Entity, &Transform, &PlayerId, &Unit, &Health, Option<&Seen>, Option<&HasGhost>), With<Structure>>,
) {
    for (e, tf, team, unit, health, seen, ghost) in &units {
        if players.allied(PLAYER, *team) {
            continue;
        }
        let visible = fog.visible(PLAYER, crate::num::Vec2n::from_vec2(tf.translation.xz()));
        let health_frac = (health.hp.to_f32() / health.max.to_f32()).clamp(0.0, 1.0);
        match (visible, seen, ghost) {
            (true, _, ghost) => {
                commands.entity(e).insert(Seen { health: health_frac });
                if let Some(HasGhost(g)) = ghost {
                    commands.entity(*g).despawn();
                    commands.entity(e).remove::<HasGhost>();
                }
            }
            (false, Some(seen), None) => {
                let model = data.catalog.unit(&unit.def).and_then(|d| d.art_path.as_deref()).and_then(|art| library.as_ref()?.peek(art));
                let Some(model) = model else { continue };
                let g = commands
                    .spawn((*tf, Visibility::default(), Ghost { health: seen.health, height: unit.height.to_f32(), radius: unit.radius.to_f32() }))
                    .id();
                spawn_model(&mut commands, g, model, *team, &mut bindposes);
                commands.entity(e).insert(HasGhost(g));
            }
            _ => {}
        }
    }
}

/// A ghost whose spot is in view again shows nothing that isn't really there: remove it.
/// (A structure still standing there is shown itself by [`hide_enemies`].)
fn clear_ghosts(mut commands: Commands, fog: Res<Fog>, ghosts: Query<(Entity, &Transform), With<Ghost>>) {
    for (e, tf) in &ghosts {
        if fog.visible(PLAYER, crate::num::Vec2n::from_vec2(tf.translation.xz())) {
            commands.entity(e).despawn();
        }
    }
}

/// Ghosts keep the health bar they had when last seen, drawn dimmed.
fn ghost_bars(mut gizmos: Gizmos, ghosts: Query<(&Transform, &Ghost)>, cam: Single<&GlobalTransform, With<Camera3d>>) {
    let right = cam.right().as_vec3().with_y(0.0).normalize_or_zero();
    for (tf, ghost) in &ghosts {
        let top = tf.translation + Vec3::Y * (ghost.height + 2.0);
        let w = ghost.radius * 1.5;
        let left = top - right * w * 0.5;
        gizmos.line(left, left + right * w, Color::srgba(0.15, 0.15, 0.15, 0.6));
        gizmos.line(left + Vec3::Y * 0.3, left + Vec3::Y * 0.3 + right * w * ghost.health, Color::srgba(0.6, 0.3, 0.2, 0.6));
    }
}

/// Cameras get the shroud pass (it reads the depth prepass).
fn attach_camera(mut commands: Commands, fog: Option<Res<Fog>>, cameras: Query<Entity, (With<Camera3d>, Without<FogSettings>)>) {
    if fog.is_none_or(|f| f.disabled()) {
        return;
    }
    for camera in &cameras {
        commands.entity(camera).insert((FogSettings::default(), DepthPrepass, Msaa::Off));
    }
}

fn update_settings(fog: Option<Res<Fog>>, mut cameras: Query<(&Camera, &GlobalTransform, &mut FogSettings)>) {
    let Some(fog) = fog else { return };
    for (camera, tf, mut settings) in &mut cameras {
        settings.world_from_clip = tf.to_matrix() * camera.clip_from_view().inverse();
        let (min, max, ..) = fog.grid();
        let (min, size) = (min.to_vec2(), (max - min).to_vec2());
        settings.area = Vec4::new(min.x, min.y, size.x, size.y);
        // Never-seen ground nearly black; explored ground dim and greyed, like the original.
        settings.shade = Vec4::new(0.08, 0.42, 0.5, 0.0);
    }
}

fn extract(mut commands: Commands, image: Extract<Option<Res<FogImage>>>, cameras: Extract<Query<(RenderEntity, &FogSettings)>>) {
    if let Some(image) = image.as_ref() {
        commands.insert_resource(FogImage(image.0.clone()));
    }
    for (entity, settings) in &cameras {
        commands.entity(entity).insert(*settings);
    }
}

#[derive(Resource)]
struct FogPipeline {
    layout: BindGroupLayoutDescriptor,
    screen_sampler: Sampler,
    fog_sampler: Sampler,
    shader: Handle<Shader>,
    vertex: FullscreenShader,
    pipelines: HashMap<TextureFormat, CachedRenderPipelineId>,
}

#[derive(Component)]
struct FogPipelineId(CachedRenderPipelineId);

fn init_pipeline(mut commands: Commands, device: Res<RenderDevice>, assets: Res<AssetServer>, vertex: Res<FullscreenShader>) {
    let layout = BindGroupLayoutDescriptor::new(
        "fog_bind_group_layout",
        &BindGroupLayoutEntries::sequential(
            ShaderStages::FRAGMENT,
            (
                texture_2d(TextureSampleType::Float { filterable: true }),
                sampler(SamplerBindingType::Filtering),
                uniform_buffer::<FogSettings>(true),
                texture_depth_2d(),
                texture_2d(TextureSampleType::Float { filterable: true }),
                sampler(SamplerBindingType::Filtering),
            ),
        ),
    );
    let shader = match ShaderRef::from("embedded://cnc_view/fog.wesl") {
        ShaderRef::Path(path) => assets.load(path),
        _ => unreachable!("embedded shader path"),
    };
    commands.insert_resource(FogPipeline {
        layout,
        screen_sampler: device.create_sampler(&SamplerDescriptor::default()),
        fog_sampler: device.create_sampler(&SamplerDescriptor { mag_filter: FilterMode::Linear, min_filter: FilterMode::Linear, ..default() }),
        shader,
        vertex: vertex.clone(),
        pipelines: HashMap::new(),
    });
}

fn prepare_pipelines(
    mut commands: Commands,
    cache: Res<PipelineCache>,
    pipeline: Option<ResMut<FogPipeline>>,
    views: Query<(Entity, &ExtractedView), With<FogSettings>>,
) {
    let Some(mut pipeline) = pipeline else { return };
    for (entity, view) in &views {
        let format = view.target_format;
        let id = match pipeline.pipelines.get(&format) {
            Some(id) => *id,
            None => {
                let id = cache.queue_render_pipeline(RenderPipelineDescriptor {
                    label: Some("fog_pipeline".into()),
                    layout: vec![pipeline.layout.clone()],
                    vertex: pipeline.vertex.to_vertex_state(),
                    fragment: Some(FragmentState {
                        shader: pipeline.shader.clone(),
                        targets: vec![Some(ColorTargetState { format, blend: None, write_mask: ColorWrites::ALL })],
                        ..default()
                    }),
                    ..default()
                });
                pipeline.pipelines.insert(format, id);
                id
            }
        };
        commands.entity(entity).insert(FogPipelineId(id));
    }
}

#[allow(clippy::too_many_arguments)]
fn fog_pass(
    view: ViewQuery<(&ViewTarget, &ViewPrepassTextures, &DynamicUniformIndex<FogSettings>, &FogPipelineId)>,
    cache: Res<PipelineCache>,
    pipeline: Option<Res<FogPipeline>>,
    uniforms: Res<ComponentUniforms<FogSettings>>,
    image: Option<Res<FogImage>>,
    gpu_images: Res<RenderAssets<GpuImage>>,
    device: Res<RenderDevice>,
    mut ctx: RenderContext,
) {
    let (target, prepass, uniform_index, pipeline_id) = view.into_inner();
    let (Some(pipeline), Some(image)) = (pipeline, image) else { return };
    let (Some(render_pipeline), Some(binding), Some(depth), Some(fog)) =
        (cache.get_render_pipeline(pipeline_id.0), uniforms.uniforms().binding(), prepass.depth_only_view(), gpu_images.get(&image.0))
    else {
        return;
    };
    let post = target.post_process_write();
    let bind_group = device.create_bind_group(
        "fog_bind_group",
        &cache.get_bind_group_layout(&pipeline.layout),
        &BindGroupEntries::sequential((post.source, &pipeline.screen_sampler, binding, depth, &fog.texture_view, &pipeline.fog_sampler)),
    );
    let mut pass = ctx.command_encoder().begin_render_pass(&RenderPassDescriptor {
        label: Some("fog_pass"),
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
    pass.set_bind_group(0, &bind_group, &[uniform_index.index()]);
    pass.draw(0..3, 0..1);
}

/// `CNC_FOG_PEEK=<secs>`: reveals the enemies' starts for the player for that long at the start of
/// the match, so enemy structures are seen once and then left as ghosts (unattended testing).
fn peek_enemy_base(data: Res<GameData>, players: Res<Players>, mut queue: ResMut<super::CommandQueue>, mut done: Local<bool>) {
    if std::mem::replace(&mut *done, true) {
        return;
    }
    let Some(secs) = std::env::var("CNC_FOG_PEEK").ok().and_then(|s| s.parse::<f32>().ok()) else { return };
    for enemy in players.enemies_of(PLAYER).filter_map(|id| players.get(id)) {
        let at = super::units::start_position(&data, enemy.start);
        let kind = super::CommandKind::Reveal {
            player: PLAYER,
            at,
            radius: crate::num::Num::int(200),
            ticks: super::ticks(crate::num::Num::from_f32(secs)),
        };
        queue.push(super::SimCommand::host(kind));
    }
}

//! Per-level lighting from the original visual environments (VE): sun, sky/ground ambient, sky
//! envmap, sky panorama, fog, exposure, tonemapping, bloom, vignette and ambient occlusion.
//!
//! A level places one or more `VisualEnvironmentReferenceObjectData`s pointing at VE blueprints
//! (`_rts/art/ve/*`). Each VE holds components (`OutdoorLightComponentData`, `SkyComponentData`,
//! `FogComponentData`, `TonemapComponentData`, `VignetteComponentData`, `DynamicAOComponentData`,
//! ...); VEs are layered by priority and a later VE's component replaces an earlier one's.
//!
//! Everything stays in the game's own light units (sun colour ~1.0): the lit materials
//! (`fb_lighting.wesl`) shade like the game's deferred outdoor-light pass and [`crate::fb_post`]
//! re-creates its auto-exposure and tonemap, so no absolute scale is needed. Bevy's own lights are
//! set up so that its PBR materials (effects, previews) land in the same units.

use std::f32::consts::PI;

use anyhow::Result;
use bevy::asset::RenderAssetUsages;
use bevy::camera::{Exposure, Hdr};
use bevy::core_pipeline::tonemapping::{DebandDither, Tonemapping};
use bevy::image::{ImageAddressMode, ImageSampler, ImageSamplerDescriptor};
use bevy::light::{CascadeShadowConfig, DirectionalLightShadowMap, GeneratedEnvironmentMapLight};
use bevy::mesh::{Indices, PrimitiveTopology};
use bevy::pbr::{DistanceFog, FogFalloff};
use bevy::prelude::*;
use bevy::render::render_resource::{Extent3d, ShaderType, TextureDimension, TextureFormat, TextureViewDescriptor, TextureViewDimension};
use serde::Deserialize;

use crate::blueprint::NameIndex;
use crate::ebx::{Ebx, Ref};
use crate::fb::Archive;
use crate::fb_post::FbPost;
use crate::fbassets;
use crate::space;

const SKY_DOME_RADIUS: f32 = 4_000.0;
/// Camera far plane that keeps the sky dome visible.
const FAR_PLANE: f32 = 6_000.0;

#[derive(Debug, Clone)]
pub struct Fog {
    pub start: f32,
    pub end: f32,
    pub color: LinearRgba,
}

/// `TonemapComponentData`: the curve and the auto-exposure that drives it.
#[derive(Debug, Clone)]
pub struct Tonemap {
    /// `TonemapMethod`: 0 linear (gamma 2.2), 1 filmic (Hejl/Burgess-Dawson), 2 filmic neutral.
    pub method: i64,
    pub middle_gray: f32,
    pub min_exposure: f32,
    pub max_exposure: f32,
    /// Seconds over which exposure moves to its target (`ExposureAdjustTime`).
    pub adjust_time: f32,
    pub bloom_scale: Vec3,
}

/// `VignetteComponentData`, applied after the tonemap curve.
#[derive(Debug, Clone)]
pub struct Vignette {
    pub scale: Vec2,
    pub exponent: f32,
    pub color: Vec3,
    pub opacity: f32,
}

#[derive(Debug, Clone)]
pub struct LevelLighting {
    /// Visual environments applied, lowest priority first.
    pub sources: Vec<String>,
    /// Unit vector toward the sun, Bevy space.
    pub sun_direction: Vec3,
    /// Unit vector toward the light that casts the sun's shadows, Bevy space: the sun raised by
    /// `SunShadowHeightScale` (see [`shadow_direction`]).
    pub shadow_direction: Vec3,
    /// `SunColor`, in game light units.
    pub sun_color: LinearRgba,
    /// Hemisphere ambient (`SkyColor` above, `GroundColor` below), in game light units.
    pub sky_color: LinearRgba,
    pub ground_color: LinearRgba,
    pub sun_specular_scale: f32,
    /// Fraction of the sky reflection left in sun shadow.
    pub sky_envmap_shadow_scale: f32,
    pub sky_brightness: f32,
    /// Equirectangular sky panorama texture and its horizontal offset in turns.
    pub panorama: Option<String>,
    pub panorama_rotation: f32,
    pub panorama_v: (f32, f32),
    pub sky_gradient: Option<String>,
    /// Sky reflection cubemap (`StaticEnvmapTexture`) and its scale.
    pub static_envmap: Option<String>,
    pub static_envmap_scale: f32,
    pub fog: Option<Fog>,
    pub tonemap: Tonemap,
    pub vignette: Option<Vignette>,
    /// `DynamicAOComponentData`, when enabled.
    pub ambient_occlusion: Option<crate::fb_ao::AoSettings>,
    pub wind: Wind,
}

/// `WindComponentData`: what sways the vegetation.
#[derive(Debug, Clone, Copy, Default)]
pub struct Wind {
    /// Horizontal direction the wind blows toward (Bevy x, z).
    pub direction: Vec2,
    pub strength: f32,
    /// `WindVariationRateMultiplier`: how fast gusts come and go.
    pub rate: f32,
    /// `WindMicroVariationMultiplier`: leaf flutter.
    pub micro: f32,
}

/// Raw EBX shapes (only the fields this module reads).
mod raw {
    use super::*;

    #[derive(Deserialize, Default, Clone, Copy, Debug)]
    #[serde(default)]
    pub struct Vec3 {
        pub x: f32,
        pub y: f32,
        pub z: f32,
    }

    impl Vec3 {
        pub fn rgba(self) -> LinearRgba {
            LinearRgba::rgb(self.x, self.y, self.z)
        }

        pub fn vec(self) -> bevy::math::Vec3 {
            bevy::math::Vec3::new(self.x, self.y, self.z)
        }
    }

    #[derive(Deserialize, Default, Clone, Copy, Debug)]
    #[serde(default)]
    pub struct Vec2 {
        pub x: f32,
        pub y: f32,
    }

    #[derive(Deserialize, Default)]
    #[serde(rename_all = "PascalCase", default)]
    pub struct VeReference {
        pub blueprint: Option<Ref>,
        pub excluded: bool,
    }

    #[derive(Deserialize, Default)]
    #[serde(rename_all = "PascalCase", default)]
    pub struct VeEntity {
        pub priority: i64,
    }

    #[derive(Deserialize, Default, Clone)]
    #[serde(rename_all = "PascalCase", default)]
    pub struct OutdoorLight {
        pub enable: bool,
        pub sun_color: Vec3,
        /// Azimuth in degrees.
        pub sun_rotation_x: f32,
        /// Elevation above the horizon in degrees.
        pub sun_rotation_y: f32,
        pub sun_shadow_height_scale: f32,
        pub sky_color: Vec3,
        pub ground_color: Vec3,
        pub sun_specular_scale: f32,
        pub sky_envmap_shadow_scale: f32,
    }

    #[derive(Deserialize, Default, Clone)]
    #[serde(rename_all = "PascalCase", default)]
    pub struct Sky {
        pub enable: bool,
        pub brightness_scale: f32,
        pub sky_gradient_texture: Option<Ref>,
        pub panoramic_texture: Option<Ref>,
        pub panoramic_rotation: f32,
        #[serde(rename = "PanoramicUVMinY")]
        pub panoramic_uv_min_y: f32,
        #[serde(rename = "PanoramicUVMaxY")]
        pub panoramic_uv_max_y: f32,
        pub static_envmap_texture: Option<Ref>,
        pub static_envmap_scale: f32,
    }

    #[derive(Deserialize, Default, Clone)]
    #[serde(rename_all = "PascalCase", default)]
    pub struct Fog {
        pub enable: bool,
        pub start: f32,
        pub end: f32,
        pub fog_color: Vec3,
    }

    #[derive(Deserialize, Default, Clone)]
    #[serde(rename_all = "PascalCase", default)]
    pub struct Tonemap {
        pub tonemap_method: i64,
        pub middle_gray: f32,
        pub min_exposure: f32,
        pub max_exposure: f32,
        pub exposure_adjust_time: f32,
        pub bloom_scale: Vec3,
    }

    #[derive(Deserialize, Default, Clone)]
    #[serde(rename_all = "PascalCase", default)]
    pub struct Vignette {
        pub enable: bool,
        pub scale: Vec2,
        pub exponent: f32,
        pub color: Vec3,
        pub opacity: f32,
    }

    #[derive(Deserialize, Default, Clone)]
    #[serde(rename_all = "PascalCase", default)]
    pub struct DynamicAo {
        pub enable: bool,
        pub ssao_fade: f32,
        pub ssao_radius: f32,
        pub ssao_max_distance_inner: f32,
        pub ssao_max_distance_outer: f32,
        pub hbao_radius: f32,
        pub hbao_angle_bias: f32,
        pub hbao_attenuation: f32,
        pub hbao_contrast: f32,
        pub hbao_max_footprint_radius: f32,
        pub hbao_power_exponent: f32,
    }

    #[derive(Deserialize, Default, Clone)]
    #[serde(rename_all = "PascalCase", default)]
    pub struct Wind {
        pub wind_direction: f32,
        pub wind_strength: f32,
        pub wind_variation_rate_multiplier: f32,
        pub wind_micro_variation_multiplier: f32,
    }
}

/// A VE's sky with its texture references resolved to asset names.
#[derive(Clone)]
struct SkyState {
    sky: raw::Sky,
    gradient: Option<String>,
    panorama: Option<String>,
    envmap: Option<String>,
}

/// Components of one VE; `None` where the VE doesn't define that component.
#[derive(Default)]
struct VeState {
    outdoor: Option<raw::OutdoorLight>,
    sky: Option<SkyState>,
    fog: Option<raw::Fog>,
    tonemap: Option<raw::Tonemap>,
    vignette: Option<raw::Vignette>,
    ao: Option<raw::DynamicAo>,
    wind: Option<raw::Wind>,
}

fn read_ve(archive: &Archive, names: &NameIndex, name: &str) -> Result<(i64, VeState)> {
    let ve = Ebx::parse(&archive.read_ebx(name)?).map_err(|e| e.context(format!("parsing {name}")))?;
    let texture = |r: &Option<Ref>| r.as_ref().and_then(Ref::file).and_then(|g| names.get(g)).map(str::to_owned);
    let priority = ve.read_first::<raw::VeEntity>("VisualEnvironmentEntityData").transpose()?.map_or(0, |e| e.priority);
    let sky = ve.read_first::<raw::Sky>("SkyComponentData").transpose()?.map(|sky| SkyState {
        gradient: texture(&sky.sky_gradient_texture),
        panorama: texture(&sky.panoramic_texture),
        envmap: texture(&sky.static_envmap_texture),
        sky,
    });
    Ok((
        priority,
        VeState {
            outdoor: ve.read_first("OutdoorLightComponentData").transpose()?,
            sky,
            fog: ve.read_first("FogComponentData").transpose()?,
            tonemap: ve.read_first("TonemapComponentData").transpose()?,
            vignette: ve.read_first("VignetteComponentData").transpose()?,
            ao: ve.read_first("DynamicAOComponentData").transpose()?,
            wind: ve.read_first("WindComponentData").transpose()?,
        },
    ))
}

/// Loads and layers the visual environments placed in `level` (e.g.
/// `levels/mp/pvp/dm_kapukai_1v1_jks/dm_kapukai_1v1_jks`).
pub fn load(archive: &Archive, level: &str) -> Result<LevelLighting> {
    let level_dir = level.rsplit_once('/').map_or(level, |(d, _)| d);
    let names = NameIndex::build(
        archive,
        &[
            "_rts/art/ve/",
            "_rts/art/share/sky",
            "_rts/art/share/cubemaps/",
            // Some VEs reflect a test cubemap.
            "_rts/art/test/techart_test/unittest/textures/cubemaps/",
            "systems/sky/",
            "systems/visualenvironment/",
            &format!("{level_dir}/lighting/"),
        ],
    )?;
    let data = Ebx::parse(&archive.read_ebx(level)?).map_err(|e| e.context(format!("parsing {level}")))?;
    let mut ves: Vec<String> = data
        .read_all::<raw::VeReference>("VisualEnvironmentReferenceObjectData")
        .filter_map(|r| r.ok())
        .filter(|r| !r.excluded)
        .filter_map(|r| r.blueprint.as_ref().and_then(Ref::file).and_then(|g| names.get(g)).map(str::to_owned))
        .collect();
    if ves.is_empty() {
        ves.push("systems/visualenvironment/default".to_owned());
    }
    let mut layered = ves.iter().map(|n| Ok((n.clone(), read_ve(archive, &names, n)?))).collect::<Result<Vec<_>>>()?;
    // Lowest priority first; editor "neutral" VEs sit underneath the level's own.
    layered.sort_by_key(|(name, (priority, _))| (*priority, !name.contains("neutral")));

    let mut merged = VeState::default();
    for (_, (_, ve)) in &layered {
        merged.outdoor = ve.outdoor.clone().filter(|o| o.enable).or(merged.outdoor.take());
        merged.sky = ve.sky.clone().filter(|s| s.sky.enable).or(merged.sky.take());
        merged.fog = ve.fog.clone().or(merged.fog.take());
        merged.tonemap = ve.tonemap.clone().or(merged.tonemap.take());
        merged.vignette = ve.vignette.clone().or(merged.vignette.take());
        merged.ao = ve.ao.clone().or(merged.ao.take());
        merged.wind = ve.wind.clone().or(merged.wind.take());
    }
    // Only the engine's default VE has wind; it underlies every level.
    let default_ve = "systems/visualenvironment/default";
    if merged.wind.is_none() && !ves.iter().any(|v| v == default_ve) {
        merged.wind = read_ve(archive, &names, default_ve)?.1.wind;
    }

    // Fallbacks are the values of `systems/visualenvironment/default`.
    #[expect(clippy::approx_constant, reason = "data values, not 1/π")]
    let outdoor = merged.outdoor.unwrap_or(raw::OutdoorLight {
        enable: true,
        sun_color: raw::Vec3 { x: 1.0, y: 0.971, z: 0.914 },
        sun_rotation_x: 0.0,
        sun_rotation_y: 60.0,
        sun_shadow_height_scale: 0.5,
        sky_color: raw::Vec3 { x: 0.318, y: 0.341, z: 0.4 },
        ground_color: raw::Vec3 { x: 0.05, y: 0.05, z: 0.05 },
        sun_specular_scale: 1.0,
        sky_envmap_shadow_scale: 1.0,
    });
    let sun_direction = space::direction(outdoor.sun_rotation_x, outdoor.sun_rotation_y);
    let shadow_direction = shadow_direction(sun_direction, outdoor.sun_shadow_height_scale);

    let tonemap = merged.tonemap.unwrap_or(raw::Tonemap {
        tonemap_method: 2,
        middle_gray: 0.25,
        min_exposure: 0.3,
        max_exposure: 3.0,
        exposure_adjust_time: 2.0,
        bloom_scale: raw::Vec3 { x: 0.05, y: 0.05, z: 0.05 },
    });

    let (sky, sky_gradient, panorama, static_envmap) = match merged.sky {
        Some(s) => (Some(s.sky), s.gradient, s.panorama, s.envmap),
        None => (None, None, None, None),
    };
    let fog = merged.fog.filter(|f| f.enable && f.end > f.start).map(|f| Fog { start: f.start, end: f.end, color: f.fog_color.rgba() });

    Ok(LevelLighting {
        sources: layered.into_iter().map(|(n, _)| n).collect(),
        sun_direction,
        shadow_direction,
        sun_color: outdoor.sun_color.rgba(),
        sky_color: outdoor.sky_color.rgba(),
        ground_color: outdoor.ground_color.rgba(),
        sun_specular_scale: outdoor.sun_specular_scale,
        sky_envmap_shadow_scale: outdoor.sky_envmap_shadow_scale,
        sky_brightness: sky.as_ref().map_or(1.0, |s| s.brightness_scale),
        panorama,
        panorama_rotation: sky.as_ref().map_or(0.0, |s| s.panoramic_rotation),
        panorama_v: sky.as_ref().map_or((0.0, 1.0), |s| (s.panoramic_uv_min_y, s.panoramic_uv_max_y)),
        sky_gradient,
        static_envmap,
        static_envmap_scale: sky.as_ref().map_or(1.0, |s| s.static_envmap_scale),
        fog,
        tonemap: Tonemap {
            method: tonemap.tonemap_method,
            middle_gray: tonemap.middle_gray,
            min_exposure: tonemap.min_exposure,
            max_exposure: tonemap.max_exposure.max(tonemap.min_exposure),
            adjust_time: tonemap.exposure_adjust_time,
            bloom_scale: tonemap.bloom_scale.vec(),
        },
        vignette: merged.vignette.filter(|v| v.enable).map(|v| Vignette {
            scale: Vec2::new(v.scale.x, v.scale.y),
            exponent: v.exponent,
            color: v.color.vec(),
            opacity: v.opacity,
        }),
        ambient_occlusion: merged.ao.filter(|a| a.enable).map(|a| crate::fb_ao::AoSettings {
            ssao_fade: a.ssao_fade,
            ssao_radius: a.ssao_radius,
            ssao_max_distance: Vec2::new(a.ssao_max_distance_inner, a.ssao_max_distance_outer),
            hbao_radius: a.hbao_radius,
            hbao_angle_bias: a.hbao_angle_bias,
            hbao_attenuation: a.hbao_attenuation,
            hbao_contrast: a.hbao_contrast,
            hbao_max_footprint_radius: a.hbao_max_footprint_radius,
            hbao_power_exponent: a.hbao_power_exponent,
        }),
        wind: merged.wind.map_or(Wind::default(), |w| Wind {
            direction: space::heading(w.wind_direction).xz(),
            strength: w.wind_strength,
            rate: w.wind_variation_rate_multiplier,
            micro: w.wind_micro_variation_multiplier,
        }),
    })
}

/// The direction the game casts sun shadows from: the sun's, with its height divided by
/// `SunShadowHeightScale`, so a low sun still casts short shadows. The capture of KapuKai (sun
/// 12.5° up, scale 0.325) projects its shadow maps along this direction, 34.3° up, while lighting
/// with the sun's own.
pub fn shadow_direction(sun: Vec3, height_scale: f32) -> Vec3 {
    if height_scale <= 0.0 {
        return sun;
    }
    Vec3::new(sun.x, sun.y / height_scale, sun.z).normalize()
}

/// The outdoor-light constants of the game's deferred lighting pass (`g_*` in
/// `Dx11/DeferredOutdoorLightTile`), as `fb_lighting.wesl` reads them.
#[derive(Clone, Copy, Debug, Default, ShaderType, Reflect)]
pub struct FbLight {
    /// xyz: unit vector towards the sun (`g_lightDir`).
    pub sun_dir: Vec4,
    /// rgb: `SunColor` (`g_keyColor`); w: `SunSpecularScale`.
    pub key_color: Vec4,
    /// rgb: `SkyColor` (`g_topColor`); w: `SkyEnvmapShadowScale`.
    pub top_color: Vec4,
    /// rgb: `GroundColor` (`g_bottomColor`); w: sky reflection scale, 0 without a reflection map.
    pub bottom_color: Vec4,
    /// xyz: direction of the hemisphere's "top" (`g_hemisphereDir`).
    pub hemisphere_dir: Vec4,
    /// x: [`DebugView`] as a number (0 normal shading).
    pub debug: Vec4,
}

/// `CNC_DEBUG_VIEW`: shows a G-buffer quantity as the game stores it instead of the lit frame,
/// untouched by the post chain, for comparison with the game's captured targets
/// (tools/pixelmatch): `albedo` (RT1: the square root of the diffuse colour), `normal` (RT0:
/// the game-space normal · 0.5 + 0.5) or `ao` (white surfaces under the AO multiply).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DebugView {
    Albedo = 1,
    Normal = 2,
    Ao = 3,
}

impl DebugView {
    pub fn from_env() -> Option<DebugView> {
        match std::env::var("CNC_DEBUG_VIEW").ok()?.as_str() {
            "albedo" => Some(DebugView::Albedo),
            "normal" => Some(DebugView::Normal),
            "ao" => Some(DebugView::Ao),
            "" => None,
            other => {
                warn!("CNC_DEBUG_VIEW={other}: expected albedo, normal or ao");
                None
            }
        }
    }
}

/// Vegetation sway, as `foliage.wesl` reads it.
#[derive(Clone, Copy, Debug, Default, ShaderType, Reflect)]
pub struct WindParams {
    /// xz: horizontal direction the wind blows toward; y: gust rate (rad/s).
    pub direction: Vec4,
    /// x: flutter frequency; y: flutter per metre of height; z: bend per square metre of height.
    pub params: Vec4,
}

/// The engine's mapping from `WindComponentData` to its shader constants isn't in the data; these
/// keep the motion to a few centimetres of flutter and a slow bend of a decimetre or two at the
/// top of a tree in the default wind (strength 2).
const FLUTTER_FREQUENCY: f32 = 6.0;
const FLUTTER_PER_STRENGTH: f32 = 0.004;
const BEND_PER_STRENGTH: f32 = 0.0015;
const GUST_RATE: f32 = 0.6;

impl Wind {
    pub fn params(&self) -> WindParams {
        WindParams {
            direction: Vec4::new(self.direction.x, GUST_RATE * self.rate, self.direction.y, 0.0),
            params: Vec4::new(FLUTTER_FREQUENCY, FLUTTER_PER_STRENGTH * self.strength * self.micro, BEND_PER_STRENGTH * self.strength, 0.0),
        }
    }
}

/// What the lit materials need: the light constants, the sky reflection cubemap and the wind.
#[derive(Resource, Clone)]
pub struct Shading {
    pub light: FbLight,
    pub envmap: Handle<Image>,
    pub wind: WindParams,
}

impl LevelLighting {
    /// Light constants and reflection cubemap for the lit materials. Levels without a static
    /// envmap get a black one (and no reflection).
    pub fn shading(&self, archive: &Archive, images: &mut Assets<Image>) -> Shading {
        let envmap = self
            .static_envmap
            .as_deref()
            .and_then(|name| fbassets::load_texture_as_stored(archive, name).map_err(|e| warn!("sky envmap {name}: {e:#}")).ok());
        let reflection = if envmap.is_some() { self.static_envmap_scale } else { 0.0 };
        let envmap = envmap.unwrap_or_else(|| hemisphere_cubemap(LinearRgba::BLACK, LinearRgba::BLACK, 1));
        let rgb = |c: LinearRgba, w: f32| Vec4::new(c.red, c.green, c.blue, w);
        Shading {
            light: FbLight {
                sun_dir: self.sun_direction.extend(0.0),
                key_color: rgb(self.sun_color, self.sun_specular_scale),
                top_color: rgb(self.sky_color, self.sky_envmap_shadow_scale),
                bottom_color: rgb(self.ground_color, reflection),
                // `SkyLightAngleFactor` tilts this in the game; how is not recovered (all but one
                // VE leave it at 0).
                hemisphere_dir: Vec4::Y,
                debug: Vec4::new(DebugView::from_env().map_or(0.0, |v| v as u8 as f32), 0.0, 0.0, 0.0),
            },
            envmap: images.add(envmap),
            wind: self.wind.params(),
        }
    }
}

/// Handles created by [`spawn_lighting`] that the camera needs.
#[derive(Resource, Clone)]
pub struct LightingAssets {
    /// Sky/ground hemisphere cubemap: ambient light for Bevy's own PBR materials.
    pub ambient_cubemap: Handle<Image>,
}

/// Marks the sky dome, which follows the camera.
#[derive(Component)]
pub struct SkyDome;

/// Keeps the sky dome centred on the camera and runs the game's post-processing. Add once to
/// the app.
pub struct LightingPlugin;

impl Plugin for LightingPlugin {
    fn build(&self, app: &mut App) {
        app.add_plugins((crate::fb_post::FbPostPlugin, crate::fb_bloom::FbBloomPlugin, crate::fb_fxaa::FbFxaaPlugin, crate::fb_ao::FbAoPlugin))
            .add_systems(PostUpdate, follow_camera.before(TransformSystems::Propagate));
    }
}

fn follow_camera(camera: Query<&Transform, (With<Camera3d>, Without<SkyDome>)>, mut domes: Query<&mut Transform, With<SkyDome>>) {
    let Some(cam) = camera.iter().next() else { return };
    for mut dome in &mut domes {
        dome.translation = cam.translation;
    }
}

/// Spawns the sun and sky dome and sets shadow/clear-colour resources. Returns the assets the
/// camera needs; pass them to [`configure_camera`].
pub fn spawn_lighting(
    commands: &mut Commands,
    meshes: &mut Assets<Mesh>,
    materials: &mut Assets<StandardMaterial>,
    images: &mut Assets<Image>,
    archive: &Archive,
    lighting: &LevelLighting,
) -> LightingAssets {
    commands.insert_resource(DirectionalLightShadowMap { size: SHADOW_MAP_SIZE });
    match fbassets::load_texture(archive, "systems/postprocess/filmgrainnoise", false) {
        Ok(grain) => commands.insert_resource(crate::fb_post::FilmGrain(images.add(grain))),
        Err(e) => warn!("film grain texture: {e:#}"),
    }
    commands.insert_resource(GlobalAmbientLight { brightness: 0.0, ..default() });
    let horizon = lighting.sky_color.mix(&lighting.ground_color, 0.5) * lighting.sky_brightness;
    commands.insert_resource(ClearColor(Color::LinearRgba(horizon)));

    let sun = lighting.sun_color;
    let peak = sun.red.max(sun.green).max(sun.blue).max(1e-3);
    commands.spawn((
        DirectionalLight {
            color: Color::LinearRgba(LinearRgba::rgb(sun.red / peak, sun.green / peak, sun.blue / peak)),
            // Bevy divides diffuse by π; this makes its materials see the game's `SunColor`.
            illuminance: PI * peak,
            shadow_maps_enabled: true,
            // The game's caster bias (rasterizer state of its shadow passes): 4 steps of the 16-bit
            // depth over a ~530 m deep slice, about 3 cm, and 2.4× the slope.
            shadow_depth_bias: 0.03,
            shadow_normal_bias: 2.4,
            ..default()
        },
        // Refitted to the view every frame by the game ([`shadow_slices`]).
        shadow_slices(1.0, 1000.0),
        // Lights the shadow maps only; the lit materials take the sun's own direction.
        Transform::from_translation(lighting.shadow_direction).looking_at(Vec3::ZERO, Vec3::Y),
    ));

    if let Some(panorama) = lighting.panorama.as_deref().and_then(|p| fbassets::load_texture(archive, p, true).ok()) {
        let mut panorama = panorama;
        panorama.sampler =
            ImageSampler::Descriptor(ImageSamplerDescriptor { address_mode_u: ImageAddressMode::Repeat, ..ImageSamplerDescriptor::linear() });
        // `Dx11/Sky`: panorama × `BrightnessScale`, in game light units like everything else.
        let b = lighting.sky_brightness;
        commands.spawn((
            Mesh3d(meshes.add(sky_dome_mesh(lighting.panorama_rotation))),
            MeshMaterial3d(materials.add(StandardMaterial {
                base_color: Color::LinearRgba(LinearRgba::rgb(b, b, b)),
                base_color_texture: Some(images.add(panorama)),
                unlit: true,
                fog_enabled: false,
                cull_mode: None,
                ..default()
            })),
            Transform::default(),
            bevy::light::NotShadowCaster,
            SkyDome,
        ));
    }

    LightingAssets { ambient_cubemap: images.add(hemisphere_cubemap(lighting.sky_color, lighting.ground_color, 32)) }
}

/// The game's high quality preset renders 1536² shadow maps (medium 1024²); Bevy needs a power of
/// two, so the next one up.
const SHADOW_MAP_SIZE: usize = 2048;

/// The game's sun shadow slices: three, split logarithmically (`ShadowmapSliceSchemeWeight` 1)
/// over the view depths `near..far`. The capture of KapuKai has slice squares of 119.3, 141.1 and
/// 166.9 m: the bounding spheres of its view frustum split this way over 109.9..182 m, which is
/// from 20 m (`RtsCamera.ShadowNearOffset`) before the nearest ground in view to the farthest.
pub fn shadow_slices(near: f32, far: f32) -> CascadeShadowConfig {
    const SLICES: usize = 3;
    let near = near.max(0.1);
    let far = far.max(near * 1.01);
    let bounds = (1..=SLICES).map(|i| near * (far / near).powf(i as f32 / SLICES as f32)).collect();
    CascadeShadowConfig { bounds, overlap_proportion: 0.1, minimum_distance: near }
}

/// Adds the level's look to a camera: HDR, the game's exposure and tonemap ([`FbPost`]) with its bloom,
/// ambient light for Bevy materials, fog, SSAO, FXAA, and a far plane that fits the sky dome.
/// `fov` is the vertical field of view in radians.
pub fn configure_camera(camera: &mut EntityCommands, lighting: &LevelLighting, assets: &LightingAssets, fov: f32) {
    let t = &lighting.tonemap;
    camera.insert((
        Hdr,
        Projection::Perspective(PerspectiveProjection { fov, far: FAR_PLANE, ..default() }),
        // Bevy scales lighting by 1 / (1.2 · 2^EV100); 1.0 keeps the game's units. Exposure
        // happens in `FbPost`.
        Exposure { ev100: -(1.2f32).log2() },
        Tonemapping::None,
        DebandDither::Disabled,
        FbPost::new(t, lighting.vignette.as_ref()),
        GeneratedEnvironmentMapLight { environment_map: assets.ambient_cubemap.clone(), intensity: 1.0, ..default() },
        // The terrain decals depth-test against the prepass's depth; the game renders without MSAA.
        bevy::core_pipeline::prepass::DepthPrepass,
        Msaa::Off,
    ));
    if let Some(f) = &lighting.fog {
        camera.insert(DistanceFog { color: Color::LinearRgba(f.color), falloff: FogFalloff::Linear { start: f.start, end: f.end }, ..default() });
    }
    if let Some(ao) = lighting.ambient_occlusion {
        camera.insert(crate::fb_ao::FbAo::new(ao, crate::fb_ao::AoMethod::from_env()));
    }
}

/// Sky dome from the horizon to the zenith (plus a skirt below the horizon), UV-mapped for an
/// equirectangular panorama whose horizon sits ~82% down the texture.
fn sky_dome_mesh(rotation_turns: f32) -> Mesh {
    const LON: usize = 64;
    const LAT: usize = 24;
    // Elevation range covered, degrees: -20 (skirt) .. 90 (zenith).
    let (el_min, el_max) = (-20.0f32, 90.0f32);
    let mut positions = Vec::new();
    let mut normals = Vec::new();
    let mut uvs = Vec::new();
    for j in 0..=LAT {
        let el = (el_min + (el_max - el_min) * j as f32 / LAT as f32).to_radians();
        for i in 0..=LON {
            let u = i as f32 / LON as f32;
            let dir = space::direction(u * 360.0, el.to_degrees());
            positions.push((dir * SKY_DOME_RADIUS).to_array());
            normals.push((-dir).to_array());
            // Panorama rows: top ≈ 45° elevation, horizon at v ≈ 0.82; higher up reuses the top row.
            let v = ((45.0 - el.to_degrees()) / 55.0).clamp(0.0, 1.0);
            uvs.push([u + rotation_turns, v]);
        }
    }
    let mut indices = Vec::new();
    for j in 0..LAT {
        for i in 0..LON {
            let a = (j * (LON + 1) + i) as u32;
            let b = a + (LON + 1) as u32;
            indices.extend_from_slice(&[a, b, a + 1, a + 1, b, b + 1]);
        }
    }
    Mesh::new(PrimitiveTopology::TriangleList, RenderAssetUsages::RENDER_WORLD)
        .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, positions)
        .with_inserted_attribute(Mesh::ATTRIBUTE_NORMAL, normals)
        .with_inserted_attribute(Mesh::ATTRIBUTE_UV_0, uvs)
        .with_inserted_indices(Indices::U32(indices))
}

/// Cubemap with sky radiance above the horizon and ground radiance below, blended across the
/// horizon; Frostbite's hemispherical ambient model.
fn hemisphere_cubemap(sky: LinearRgba, ground: LinearRgba, size: u32) -> Image {
    // Face order +X, -X, +Y, -Y, +Z, -Z; (right, up, forward) axes per face.
    let faces: [(Vec3, Vec3, Vec3); 6] = [
        (Vec3::NEG_Z, Vec3::Y, Vec3::X),
        (Vec3::Z, Vec3::Y, Vec3::NEG_X),
        (Vec3::X, Vec3::NEG_Z, Vec3::Y),
        (Vec3::X, Vec3::Z, Vec3::NEG_Y),
        (Vec3::X, Vec3::Y, Vec3::Z),
        (Vec3::NEG_X, Vec3::Y, Vec3::NEG_Z),
    ];
    let mut data = Vec::with_capacity((size * size * 6 * 8) as usize);
    for (right, up, forward) in faces {
        for y in 0..size {
            for x in 0..size {
                let s = (x as f32 + 0.5) / size as f32 * 2.0 - 1.0;
                let t = (y as f32 + 0.5) / size as f32 * 2.0 - 1.0;
                let dir = (forward + right * s - up * t).normalize();
                let w = (dir.y * 2.5).clamp(-1.0, 1.0) * 0.5 + 0.5;
                let c = ground.mix(&sky, w);
                for v in [c.red, c.green, c.blue, 1.0] {
                    data.extend_from_slice(&half::f16::from_f32(v).to_le_bytes());
                }
            }
        }
    }
    let mut image = Image::new(
        Extent3d { width: size, height: size, depth_or_array_layers: 6 },
        TextureDimension::D2,
        data,
        TextureFormat::Rgba16Float,
        RenderAssetUsages::RENDER_WORLD,
    );
    image.texture_view_descriptor = Some(TextureViewDescriptor { dimension: Some(TextureViewDimension::Cube), ..default() });
    image
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shadows_are_cast_from_the_raised_sun() {
        // KapuKai: sun heading 195°, 12.5° up, `SunShadowHeightScale` 0.325. The capture's
        // `g_shadowmapTransform` deepens along (0.2138, -0.5635, 0.7980) in game space: the
        // shadows' light travels that way.
        let sun = space::direction(195.0, 12.5);
        let toward = shadow_direction(sun, 0.325);
        let travel = space::vec3(Vec3::new(0.2138, -0.5635, 0.7980));
        assert!(toward.abs_diff_eq(-travel, 1e-3), "{toward}");
    }

    /// Diameter of the bounding sphere of a 1280×720, 25° view frustum between two view depths.
    fn slice_diameter(near: f32, far: f32) -> f32 {
        let (ty, tx) = (12.5f32.to_radians().tan(), 12.5f32.to_radians().tan() * 16.0 / 9.0);
        let corners: Vec<Vec3> = [near, far]
            .iter()
            .flat_map(|&d| [(-1.0, -1.0), (-1.0, 1.0), (1.0, -1.0), (1.0, 1.0)].map(|(x, y)| Vec3::new(x * tx * d, y * ty * d, -d)))
            .collect();
        let centre = corners.iter().sum::<Vec3>() / corners.len() as f32;
        2.0 * corners.iter().map(|c| c.distance(centre)).fold(0.0, f32::max)
    }

    #[test]
    fn slices_split_the_view_like_the_captured_ones() {
        let slices = shadow_slices(109.9, 181.95);
        let mut from = slices.minimum_distance;
        for (to, captured) in slices.bounds.iter().zip([119.294, 141.112, 166.921]) {
            assert!((slice_diameter(from, *to) - captured).abs() < 0.1, "{from}..{to}");
            from = *to;
        }
    }
}

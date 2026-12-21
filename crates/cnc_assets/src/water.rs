//! Lakes and ponds: the water surfaces a terrain's `.decals` resource carries ([`Lake`]), drawn
//! the way the game draws them.
//!
//! The game draws each lake after its lighting pass, onto the lit HDR frame: premultiplied
//! (`One`, `InvSrcAlpha`), depth tested against the scene without writing depth, unfogged. Its
//! surface shader (a compiled shader graph, e.g. `TW_KapuKaiWater_Mild`) scrolls two rotated
//! copies of a normal map, reflects the sky envmap with a Fresnel term, tints by the hemisphere
//! ambient and fades out where the ground underneath is less than 4/3 m deep. `water.wesl` is
//! that shader, read from its disassembly in the level shaderdb (DXBC e96a9cf8, vertex shader
//! 2fc9a232); [`shader`] has each water shader's constants.

use bevy::asset::{RenderAssetUsages, embedded_asset};
use bevy::image::{ImageAddressMode, ImageSampler, ImageSamplerDescriptor};
use bevy::light::NotShadowCaster;
use bevy::mesh::{Indices, PrimitiveTopology};
use bevy::prelude::*;
use bevy::render::render_resource::{AsBindGroup, ShaderType};
use bevy::shader::ShaderRef;

use crate::decals::Lake;
use crate::fb::Archive;
use crate::fbassets;
use crate::lighting::{FbLight, Shading};
use crate::space;

/// A water shader's constants (`externalConstants` of the captured draws) and normal map.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WaterShader {
    /// `WaterColor`: the water's own colour, lit by the hemisphere ambient.
    pub color: [f32; 3],
    /// `ReflectionColor`: added to the ambient where the Fresnel term is high.
    pub reflection: [f32; 3],
    pub fresnel_exponent: f32,
    pub fresnel_mult: f32,
    pub normal_map: &'static str,
}

/// The water shaders of the levels. `TW_KapuKaiWater_Mild`'s constants are the capture's (road
/// pose); its normal map is the captured one, matched by content. The other levels' shaders
/// (`TW_ChemicalRunoffWater_*`, `TW_Oasis_OceanWater_*`) have not been captured and draw like it.
pub fn shader(name: &str) -> WaterShader {
    const KAPUKAI: WaterShader = WaterShader {
        color: [0.064, 0.027, 0.008],
        reflection: [0.121, 0.123, 0.173],
        fresnel_exponent: 0.85,
        fresnel_mult: 0.04,
        normal_map: "_rts/art/share/terrain/water_stagnent_nm",
    };
    if name != "tw_kapukaiwater_mild" {
        warn!("water shader {name} is not ported; drawing it as tw_kapukaiwater_mild");
    }
    KAPUKAI
}

/// `water.wesl`'s constants.
#[derive(Clone, Copy, Debug, Default, ShaderType, Reflect)]
pub struct WaterParams {
    /// rgb `WaterColor`.
    pub color: Vec4,
    /// rgb `ReflectionColor`.
    pub reflection: Vec4,
    /// x `fresnelExponent`, y `fresnelMult`.
    pub fresnel: Vec4,
}

#[derive(Asset, AsBindGroup, Reflect, Debug, Clone)]
pub struct WaterMaterial {
    #[uniform(0)]
    pub params: WaterParams,
    #[uniform(1)]
    pub light: FbLight,
    #[texture(2)]
    #[sampler(3)]
    pub normal_map: Handle<Image>,
    #[texture(4, dimension = "cube")]
    #[sampler(5)]
    pub envmap: Handle<Image>,
}

impl Material for WaterMaterial {
    fn fragment_shader() -> ShaderRef {
        "embedded://cnc_assets/water.wesl".into()
    }

    fn alpha_mode(&self) -> AlphaMode {
        AlphaMode::Premultiplied
    }
}

/// A lake's mesh in Bevy space: position, normal and tangent (the game's vertex shader builds its
/// tangent frame from these two).
pub fn lake_mesh(lake: &Lake) -> Mesh {
    let to_bevy = |v: &[[f32; 3]]| v.iter().map(|&p| space::array(p).to_array()).collect::<Vec<_>>();
    let tangents: Vec<[f32; 4]> = lake.tangents.iter().map(|&t| space::array(t).extend(1.0).to_array()).collect();
    Mesh::new(PrimitiveTopology::TriangleList, RenderAssetUsages::RENDER_WORLD)
        .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, to_bevy(&lake.positions))
        .with_inserted_attribute(Mesh::ATTRIBUTE_NORMAL, to_bevy(&lake.normals))
        .with_inserted_attribute(Mesh::ATTRIBUTE_TANGENT, tangents)
        .with_inserted_indices(Indices::U32(lake.indices.clone()))
}

/// Spawns `lakes` under `root`. Needs [`WaterPlugin`]; without it nothing is drawn.
pub fn spawn_lakes(
    commands: &mut Commands,
    meshes: &mut Assets<Mesh>,
    images: &mut Assets<Image>,
    archive: &Archive,
    lakes: &[Lake],
    shading: &Shading,
    root: Entity,
) {
    if lakes.is_empty() {
        return;
    }
    let mut materials: Vec<(String, WaterMaterial)> = Vec::new();
    let mut spawned = Vec::new();
    for lake in lakes {
        if !materials.iter().any(|(n, _)| *n == lake.shader) {
            let s = shader(&lake.shader);
            let normal_map = match fbassets::load_texture(archive, s.normal_map, false) {
                Ok(mut image) => {
                    image.sampler = ImageSampler::Descriptor(ImageSamplerDescriptor {
                        address_mode_u: ImageAddressMode::Repeat,
                        address_mode_v: ImageAddressMode::Repeat,
                        anisotropy_clamp: 4,
                        ..ImageSamplerDescriptor::linear()
                    });
                    images.add(image)
                }
                Err(e) => {
                    warn!("water normal map {}: {e:#}", s.normal_map);
                    images.add(crate::terrain::solid_image([128, 128, 255, 255]))
                }
            };
            let params = WaterParams {
                color: Vec3::from(s.color).extend(0.0),
                reflection: Vec3::from(s.reflection).extend(0.0),
                fresnel: Vec4::new(s.fresnel_exponent, s.fresnel_mult, 0.0, 0.0),
            };
            materials.push((lake.shader.clone(), WaterMaterial { params, light: shading.light, normal_map, envmap: shading.envmap.clone() }));
        }
        let mesh = meshes.add(lake_mesh(lake));
        let entity = commands.spawn((Mesh3d(mesh), Transform::default(), NotShadowCaster, ChildOf(root))).id();
        spawned.push((entity, lake.shader.clone()));
    }
    // The material type is registered by a plugin the caller may not have added.
    commands.queue(move |world: &mut World| {
        let Some(mut assets) = world.get_resource_mut::<Assets<WaterMaterial>>() else { return };
        let handles: Vec<(String, Handle<WaterMaterial>)> = materials.into_iter().map(|(n, m)| (n, assets.add(m))).collect();
        for (entity, shader) in spawned {
            if let Some((_, h)) = handles.iter().find(|(n, _)| *n == shader) {
                world.entity_mut(entity).insert(MeshMaterial3d(h.clone()));
            }
        }
    });
}

pub struct WaterPlugin;

impl Plugin for WaterPlugin {
    fn build(&self, app: &mut App) {
        embedded_asset!(app, "water.wesl");
        app.add_plugins(MaterialPlugin::<WaterMaterial>::default());
    }
}

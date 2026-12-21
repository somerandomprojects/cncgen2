//! Unit/building/prop material: StandardMaterial (diffuse + normal map) extended with the game's
//! SSO (specular/gloss) map, team-colour paint mask and outdoor lighting (`fb_lighting.wesl`).
//! Terrain scatter uses the same shading on vertices swayed by the wind (`foliage.wesl`).

use bevy::asset::embedded_asset;
use bevy::pbr::{ExtendedMaterial, MaterialExtension};
use bevy::prelude::*;
use bevy::render::render_resource::AsBindGroup;
use bevy::shader::{ShaderRef, load_shader_library};

use crate::lighting::{FbLight, Shading, WindParams};

pub type TeamMaterial = ExtendedMaterial<StandardMaterial, TeamExtension>;

#[derive(Asset, AsBindGroup, Reflect, Debug, Clone)]
pub struct TeamExtension {
    #[uniform(100)]
    pub team_color: LinearRgba,
    #[texture(101)]
    #[sampler(102)]
    pub sso: Handle<Image>,
    #[texture(103)]
    #[sampler(104)]
    pub age: Handle<Image>,
    #[uniform(105)]
    pub light: FbLight,
    #[texture(106, dimension = "cube")]
    #[sampler(107)]
    pub envmap: Handle<Image>,
}

impl TeamExtension {
    pub fn new(shading: &Shading, team_color: LinearRgba, sso: Handle<Image>, age: Handle<Image>) -> Self {
        TeamExtension { team_color, sso, age, light: shading.light, envmap: shading.envmap.clone() }
    }
}

impl MaterialExtension for TeamExtension {
    fn fragment_shader() -> ShaderRef {
        "embedded://cnc_assets/team_material.wesl".into()
    }
}

pub type FoliageMaterial = ExtendedMaterial<StandardMaterial, FoliageExtension>;

/// [`TeamExtension`]'s bindings (the fragment shader is shared) plus the wind.
#[derive(Asset, AsBindGroup, Reflect, Debug, Clone)]
pub struct FoliageExtension {
    #[uniform(100)]
    pub team_color: LinearRgba,
    #[texture(101)]
    #[sampler(102)]
    pub sso: Handle<Image>,
    #[texture(103)]
    #[sampler(104)]
    pub age: Handle<Image>,
    #[uniform(105)]
    pub light: FbLight,
    #[texture(106, dimension = "cube")]
    #[sampler(107)]
    pub envmap: Handle<Image>,
    #[uniform(108)]
    pub wind: WindParams,
}

impl FoliageExtension {
    pub fn new(team: TeamExtension, wind: WindParams) -> Self {
        let TeamExtension { team_color, sso, age, light, envmap } = team;
        FoliageExtension { team_color, sso, age, light, envmap, wind }
    }
}

impl MaterialExtension for FoliageExtension {
    fn vertex_shader() -> ShaderRef {
        "embedded://cnc_assets/foliage.wesl".into()
    }

    fn fragment_shader() -> ShaderRef {
        "embedded://cnc_assets/team_material.wesl".into()
    }

    // Shadows and the depth prepass sway with the leaves.
    fn prepass_vertex_shader() -> ShaderRef {
        "embedded://cnc_assets/foliage_prepass.wesl".into()
    }
}

pub struct TeamMaterialPlugin;

impl Plugin for TeamMaterialPlugin {
    fn build(&self, app: &mut App) {
        load_shader_library!(app, "fb_lighting.wesl");
        load_shader_library!(app, "wind.wesl");
        embedded_asset!(app, "team_material.wesl");
        embedded_asset!(app, "foliage.wesl");
        embedded_asset!(app, "foliage_prepass.wesl");
        app.add_plugins((MaterialPlugin::<TeamMaterial>::default(), MaterialPlugin::<FoliageMaterial>::default()));
    }
}

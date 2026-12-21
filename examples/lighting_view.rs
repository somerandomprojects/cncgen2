//! A map lit with its original visual environment, with a few units near the first start.
//!
//! - `CNC_LEVEL`: level partition (default KapuKai 1v1).
//! - `CNC_CAM="x,y,z[,tx,ty,tz]"`: camera position and target in Bevy space.
//! - `CNC_SCREENSHOT=<png>` (+ `CNC_SCREENSHOT_FRAMES`): save a screenshot, then exit.

use std::path::PathBuf;

use bevy::prelude::*;
use bevy::render::view::screenshot::{Screenshot, save_to_disk};
use rts_proto::level::{self, LevelScene};
use rts_proto::lighting::{self, LevelLighting, LightingAssets, LightingPlugin};
use rts_proto::team_material::{FoliageMaterial, TeamExtension, TeamMaterial, TeamMaterialPlugin};
use rts_proto::{fb, fbassets};

const DEFAULT_LEVEL: &str = "levels/mp/pvp/dm_kapukai_1v1_jks/dm_kapukai_1v1_jks";
const UNITS: [&str; 4] = [
    "_rts/art/_eur/eu_mediumcannontank/eu_mediumcannontank",
    "_rts/art/_gla/gu_mediumcannontank/gu_mediumcannontank",
    "_rts/art/_asia/au_mediumguntank/au_mediumguntank",
    "_rts/art/_eur/es_commandcenter/es_commandcenter",
];

#[derive(Resource)]
struct Loaded {
    archive: fb::Archive,
    materials: fbassets::MaterialDb,
    scene: LevelScene,
    lighting: LevelLighting,
}

#[derive(Resource)]
struct Shot {
    path: PathBuf,
    frames: u32,
}

fn main() {
    let data_dir = std::env::var_os("CNC_DATA").map(PathBuf::from).expect("set CNC_DATA to the game's Data directory");
    let level_name = std::env::var("CNC_LEVEL").unwrap_or_else(|_| DEFAULT_LEVEL.into());
    let archive = fb::Archive::open(&data_dir).expect("opening game data");
    let materials = fbassets::MaterialDb::build(&archive).expect("building material database");
    let scene = level::load_level(&archive, &level_name).expect("loading level");
    let started = std::time::Instant::now();
    let lighting = lighting::load(&archive, &level_name).expect("loading lighting");
    println!("lighting in {:.1?}: {lighting:#?}", started.elapsed());

    let mut app = App::new();
    app.add_plugins(
        DefaultPlugins.set(WindowPlugin { primary_window: Some(Window { title: "C&C lighting viewer".into(), ..default() }), ..default() }),
    )
    .add_plugins((LightingPlugin, TeamMaterialPlugin, rts_proto::terrain::TerrainMaterialPlugin))
    .insert_resource(Loaded { archive, materials, scene, lighting })
    .add_systems(Startup, setup);
    if let Some(path) = std::env::var_os("CNC_SCREENSHOT") {
        let frames = std::env::var("CNC_SCREENSHOT_FRAMES").ok().and_then(|f| f.parse().ok()).unwrap_or(450);
        app.insert_resource(Shot { path: path.into(), frames }).add_systems(Update, screenshot);
    }
    app.run();
}

fn setup(
    mut commands: Commands,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<TeamMaterial>>,
    mut foliage: ResMut<Assets<FoliageMaterial>>,
    mut std_materials: ResMut<Assets<StandardMaterial>>,
    mut images: ResMut<Assets<Image>>,
    loaded: Res<Loaded>,
) {
    let shading = loaded.lighting.shading(&loaded.archive, &mut images);
    level::spawn_level(
        &mut commands,
        &mut meshes,
        &mut materials,
        &mut foliage,
        &mut images,
        &loaded.archive,
        &loaded.materials,
        &loaded.scene,
        &shading,
        true,
        |_| None,
    );

    let start = loaded.scene.start_positions.first().copied().unwrap_or(Vec3::ZERO);
    let dir = (-start).with_y(0.0).normalize_or(Vec3::NEG_Z);
    let side = dir.cross(Vec3::Y);
    let ground = |p: Vec3| p.with_y(loaded.scene.heightfield.height_at_bevy(p.x, p.z));
    let black = images.add(rts_proto::terrain::solid_image([0, 0, 0, 255]));
    for (i, unit) in UNITS.iter().enumerate() {
        let Ok(set) = fbassets::load_mesh_set(&loaded.archive, &format!("{unit}_mesh")) else { continue };
        let textures = loaded.materials.mesh_textures(&loaded.archive, &format!("{unit}_mesh")).unwrap_or_default();
        let at = if i == 3 { start } else { start + dir * 70.0 + side * (i as f32 - 1.0) * 20.0 };
        let root = commands
            .spawn((Transform::from_translation(ground(at)).with_rotation(Quat::from_rotation_arc(Vec3::NEG_Z, dir)), Visibility::default()))
            .id();
        for section in set.sections {
            let t = textures.get(section.material_index).cloned().unwrap_or_default();
            let mut tex = |n: Option<String>, srgb| n.and_then(|n| fbassets::load_texture(&loaded.archive, &n, srgb).ok()).map(|i| images.add(i));
            let base = StandardMaterial {
                base_color_texture: tex(t.diffuse, true),
                normal_map_texture: tex(t.normal, false),
                flip_normal_map_y: true,
                ..default()
            };
            let sso = tex(t.sso, false).unwrap_or_else(|| black.clone());
            let age = tex(t.age, true).unwrap_or_else(|| black.clone());
            let material = TeamMaterial { base, extension: TeamExtension::new(&shading, LinearRgba::rgb(0.05, 0.25, 1.0), sso, age) };
            commands.spawn((Mesh3d(meshes.add(section.mesh)), MeshMaterial3d(materials.add(material)), ChildOf(root)));
        }
    }

    let (eye, target) = match std::env::var("CNC_CAM").map(|s| s.split(',').filter_map(|v| v.trim().parse().ok()).collect::<Vec<f32>>()) {
        Ok(v) if v.len() >= 6 => (Vec3::new(v[0], v[1], v[2]), Vec3::new(v[3], v[4], v[5])),
        _ => {
            let focus = ground(start + dir * 60.0);
            (focus - dir * 120.0 + Vec3::Y * 150.0, focus)
        }
    };
    let transform = Transform::from_translation(eye).looking_at(target, Vec3::Y);

    let lit: LightingAssets =
        lighting::spawn_lighting(&mut commands, &mut meshes, &mut std_materials, &mut images, &loaded.archive, &loaded.lighting);
    let mut camera = commands.spawn((Camera3d::default(), transform));
    lighting::configure_camera(&mut camera, &loaded.lighting, &lit, std::f32::consts::FRAC_PI_4);
}

fn screenshot(mut commands: Commands, mut shot: ResMut<Shot>, mut exit: MessageWriter<AppExit>) {
    shot.frames = shot.frames.saturating_sub(1);
    match shot.frames {
        30 => {
            commands.spawn(Screenshot::primary_window()).observe(save_to_disk(shot.path.clone()));
        }
        0 => {
            exit.write(AppExit::Success);
        }
        _ => {}
    }
}

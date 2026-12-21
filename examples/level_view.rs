//! Renders a multiplayer map: terrain plus static props, in game units.
//!
//! - `CNC_LEVEL`: LevelData partition (default KapuKai 1v1).
//! - `CNC_CAM="x,y,z[,tx,ty,tz]"`: camera position and target in Bevy space (game `(x, y, z)` is `(-x, y, -z)`).
//! - `CNC_SCREENSHOT=<png>`: save a screenshot after loading, then exit.
//!
//! Controls: WASD pan, Q/E rotate, wheel zoom.

use std::path::PathBuf;

use bevy::input::mouse::AccumulatedMouseScroll;
use bevy::prelude::*;
use bevy::render::view::screenshot::{Screenshot, save_to_disk};
use rts_proto::level::{self, LevelScene};
use rts_proto::lighting::{self, LevelLighting, LightingPlugin};
use rts_proto::team_material::{FoliageMaterial, TeamMaterial, TeamMaterialPlugin};
use rts_proto::{fb, fbassets};

const DEFAULT_LEVEL: &str = "levels/mp/pvp/dm_kapukai_1v1_jks/dm_kapukai_1v1_jks";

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

#[derive(Component)]
struct Orbit {
    target: Vec3,
    distance: f32,
    yaw: f32,
    pitch: f32,
}

fn main() {
    let data_dir = std::env::var_os("CNC_DATA").map(PathBuf::from).expect("set CNC_DATA to the game's Data directory");
    let level_name = std::env::var("CNC_LEVEL").unwrap_or_else(|_| DEFAULT_LEVEL.into());
    let started = std::time::Instant::now();
    let archive = fb::Archive::open(&data_dir).expect("opening game data");
    let materials = fbassets::MaterialDb::build(&archive).expect("building material database");
    let scene = level::load_level(&archive, &level_name).expect("loading level");
    let lighting = lighting::load(&archive, &level_name).expect("loading lighting");
    let hf = &scene.heightfield;
    println!(
        "{}: {} placements, {} landmarks, starts {:?}, terrain {}x{} @ {} m from {:?}, loaded in {:.1?}",
        scene.name,
        scene.placements.len(),
        scene.landmarks.len(),
        scene.start_positions,
        hf.size,
        hf.size,
        hf.cell,
        hf.origin,
        started.elapsed()
    );

    let mut app = App::new();
    app.add_plugins(DefaultPlugins.set(WindowPlugin { primary_window: Some(Window { title: "C&C level viewer".into(), ..default() }), ..default() }))
        .add_plugins((rts_proto::terrain::TerrainMaterialPlugin, TeamMaterialPlugin, LightingPlugin))
        .insert_resource(Loaded { archive, materials, scene, lighting })
        .add_systems(Startup, setup)
        .add_systems(Update, (orbit_camera, draw_markers));
    if let Some(path) = std::env::var_os("CNC_SCREENSHOT") {
        app.insert_resource(Shot { path: path.into(), frames: 400 }).add_systems(Update, screenshot);
    }
    app.run();
}

fn parse_floats(s: &str) -> Vec<f32> {
    s.split(',').filter_map(|v| v.trim().parse().ok()).collect()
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
    let started = std::time::Instant::now();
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
    println!("spawned in {:.1?}", started.elapsed());
    let lit = lighting::spawn_lighting(&mut commands, &mut meshes, &mut std_materials, &mut images, &loaded.archive, &loaded.lighting);

    let start = loaded.scene.start_positions.first().copied().unwrap_or(Vec3::ZERO);
    let (eye, target) = match std::env::var("CNC_CAM").map(|s| parse_floats(&s)) {
        Ok(v) if v.len() >= 6 => (Vec3::new(v[0], v[1], v[2]), Vec3::new(v[3], v[4], v[5])),
        Ok(v) if v.len() >= 3 => (Vec3::new(v[0], v[1], v[2]), Vec3::new(v[0], 0.0, v[2] - 1.0)),
        _ => (start + Vec3::new(0.0, 140.0, 120.0), start),
    };
    let offset = eye - target;
    let distance = offset.length();
    let mut camera = commands.spawn((
        Camera3d::default(),
        Transform::from_translation(eye).looking_at(target, Vec3::Y),
        Orbit { target, distance, yaw: offset.x.atan2(offset.z), pitch: (offset.y / distance).asin() },
    ));
    lighting::configure_camera(&mut camera, &loaded.lighting, &lit, std::f32::consts::FRAC_PI_4);
}

fn orbit_camera(
    time: Res<Time>,
    keys: Res<ButtonInput<KeyCode>>,
    scroll: Res<AccumulatedMouseScroll>,
    loaded: Res<Loaded>,
    mut cam: Single<(&mut Transform, &mut Orbit)>,
) {
    let (tf, orbit) = &mut *cam;
    let dt = time.delta_secs();
    let mut pan = Vec2::ZERO;
    if keys.pressed(KeyCode::KeyW) {
        pan.y -= 1.0;
    }
    if keys.pressed(KeyCode::KeyS) {
        pan.y += 1.0;
    }
    if keys.pressed(KeyCode::KeyA) {
        pan.x -= 1.0;
    }
    if keys.pressed(KeyCode::KeyD) {
        pan.x += 1.0;
    }
    if keys.pressed(KeyCode::KeyQ) {
        orbit.yaw += 1.5 * dt;
    }
    if keys.pressed(KeyCode::KeyE) {
        orbit.yaw -= 1.5 * dt;
    }
    let delta = Quat::from_rotation_y(orbit.yaw) * Vec3::new(pan.x, 0.0, pan.y) * orbit.distance * dt;
    orbit.target += delta;
    orbit.target.y = loaded.scene.heightfield.height_at_bevy(orbit.target.x, orbit.target.z);
    orbit.distance = (orbit.distance * (1.0 - scroll.delta.y * 0.1)).clamp(10.0, 2000.0);
    let dir = Vec3::new(orbit.pitch.cos() * orbit.yaw.sin(), orbit.pitch.sin(), orbit.pitch.cos() * orbit.yaw.cos());
    **tf = Transform::from_translation(orbit.target + dir * orbit.distance).looking_at(orbit.target, Vec3::Y);
}

fn draw_markers(mut gizmos: Gizmos, loaded: Res<Loaded>) {
    for (i, start) in loaded.scene.start_positions.iter().enumerate() {
        let color = if i == 0 { Color::srgb(0.2, 0.5, 1.0) } else { Color::srgb(1.0, 0.25, 0.2) };
        gizmos.sphere(Isometry3d::from_translation(*start + Vec3::Y * 4.0), 6.0, color);
    }
    for landmark in &loaded.scene.landmarks {
        gizmos.circle(
            Isometry3d::new(landmark.position + Vec3::Y * 0.5, Quat::from_rotation_x(std::f32::consts::FRAC_PI_2)),
            8.0,
            Color::srgb(1.0, 0.9, 0.2),
        );
    }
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

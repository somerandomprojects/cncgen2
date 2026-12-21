//! Visualises the navigation grid on a level: blocked cells and a tank-sized path between the two
//! start positions.
//!
//! - `CNC_LEVEL`: LevelData partition (default KapuKai 1v1).
//! - `CNC_CAM="x,y,z[,tx,ty,tz]"`: camera position and target in Bevy space.
//! - `CNC_SCREENSHOT=<png>`: save a screenshot after loading, then exit.
//! - `CNC_NAV_RADIUS`: unit radius for the path (default 3.5 m, a tank).
//!
//! Controls: WASD pan, Q/E rotate, wheel zoom.

use std::path::PathBuf;
use std::time::Instant;

use bevy::asset::RenderAssetUsages;
use bevy::input::mouse::AccumulatedMouseScroll;
use bevy::mesh::{Indices, PrimitiveTopology};
use bevy::prelude::*;
use bevy::render::view::screenshot::{Screenshot, save_to_disk};
use cnc_sim::nav::{CellRadius, Mover, NavGrid, UnitTable};
use cnc_sim::num::{Num, Vec2n};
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
    grid: NavGrid,
    path: Vec<Vec2>,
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
    let radius: f32 = std::env::var("CNC_NAV_RADIUS").ok().and_then(|r| r.parse().ok()).unwrap_or(3.5);
    let archive = fb::Archive::open(&data_dir).expect("opening game data");
    let materials = fbassets::MaterialDb::build(&archive).expect("building material database");
    let scene = level::load_level(&archive, &level_name).expect("loading level");
    let lighting = lighting::load(&archive, &level_name).expect("loading lighting");

    let t = Instant::now();
    let mut grid = NavGrid::build(&archive, &scene).expect("building nav grid");
    let blocked = (0..grid.height).flat_map(|r| (0..grid.width).map(move |c| (c, r))).filter(|&c| grid.is_blocked(c)).count();
    let (lo, hi) = grid.bounds();
    println!(
        "grid {}x{} @ {} m over {:?}..{:?}: {blocked} blocked cells, built in {:.1?}",
        grid.width,
        grid.height,
        grid.cell,
        lo.to_vec2(),
        hi.to_vec2(),
        t.elapsed()
    );

    let starts: Vec<Vec2n> = scene.start_positions.iter().map(|p| Vec2n::from_vec2(Vec2::new(p.x, p.z))).collect();
    let (a, b) = (starts[0], starts[1 % starts.len()]);
    let mover = Mover::ground(1, CellRadius::of(Num::from_f32(radius), grid.cell));
    let units = UnitTable::default();
    let t = Instant::now();
    let path: Vec<Vec2> = grid.find_path(&mover, &units, a, b).expect("path between starts").points().into_iter().map(Vec2n::to_vec2).collect();
    let first = t.elapsed();
    let t = Instant::now();
    let runs = 50;
    for i in 0..runs {
        let jitter = Vec2n::from_vec2(Vec2::new((i % 7) as f32 * 9.0, (i / 7) as f32 * 9.0));
        grid.find_path(&mover, &units, a + jitter, b - jitter);
    }
    println!(
        "path {} waypoints, {:.0} m; first {:.2?}, then {:.2?} avg",
        path.len(),
        path.windows(2).map(|w| w[0].distance(w[1])).sum::<f32>(),
        first,
        t.elapsed() / runs
    );

    let mut app = App::new();
    app.add_plugins(DefaultPlugins.set(WindowPlugin { primary_window: Some(Window { title: "C&C nav viewer".into(), ..default() }), ..default() }))
        .add_plugins((TeamMaterialPlugin, LightingPlugin))
        .insert_resource(Loaded { archive, materials, scene, lighting, grid, path })
        .add_systems(Startup, setup)
        .add_systems(Update, (orbit_camera, draw_nav));
    if let Some(path) = std::env::var_os("CNC_SCREENSHOT") {
        app.insert_resource(Shot { path: path.into(), frames: 400 }).add_systems(Update, screenshot);
    }
    app.run();
}

fn parse_floats(s: &str) -> Vec<f32> {
    s.split(',').filter_map(|v| v.trim().parse().ok()).collect()
}

/// One quad per blocked cell, draped on the terrain.
fn blocked_mesh(grid: &NavGrid, scene: &LevelScene) -> Mesh {
    let mut positions = Vec::new();
    let mut indices = Vec::new();
    let hf = &scene.heightfield;
    let h = grid.cell.to_f32() * 0.5;
    for row in 0..grid.height {
        for col in 0..grid.width {
            if !grid.is_blocked((col, row)) {
                continue;
            }
            let c = grid.cell_center((col, row)).to_vec2();
            let base = positions.len() as u32;
            for (dx, dz) in [(-h, -h), (h, -h), (h, h), (-h, h)] {
                let (x, z) = (c.x + dx, c.y + dz);
                positions.push([x, hf.height_at_bevy(x, z) + 1.0, z]);
            }
            indices.extend_from_slice(&[base, base + 2, base + 1, base, base + 3, base + 2]);
        }
    }
    let normals = vec![[0.0, 1.0, 0.0]; positions.len()];
    Mesh::new(PrimitiveTopology::TriangleList, RenderAssetUsages::RENDER_WORLD)
        .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, positions)
        .with_inserted_attribute(Mesh::ATTRIBUTE_NORMAL, normals)
        .with_inserted_indices(Indices::U32(indices))
}

fn setup(
    mut commands: Commands,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
    mut team_materials: ResMut<Assets<TeamMaterial>>,
    mut foliage: ResMut<Assets<FoliageMaterial>>,
    mut images: ResMut<Assets<Image>>,
    loaded: Res<Loaded>,
) {
    let shading = loaded.lighting.shading(&loaded.archive, &mut images);
    level::spawn_level(
        &mut commands,
        &mut meshes,
        &mut team_materials,
        &mut foliage,
        &mut images,
        &loaded.archive,
        &loaded.materials,
        &loaded.scene,
        &shading,
        true,
        |_| None,
    );
    let lit = lighting::spawn_lighting(&mut commands, &mut meshes, &mut materials, &mut images, &loaded.archive, &loaded.lighting);
    commands.spawn((
        Mesh3d(meshes.add(blocked_mesh(&loaded.grid, &loaded.scene))),
        MeshMaterial3d(materials.add(StandardMaterial {
            base_color: Color::srgba(1.0, 0.1, 0.6, 0.45),
            alpha_mode: AlphaMode::Blend,
            unlit: true,
            cull_mode: None,
            ..default()
        })),
    ));

    let (eye, target) = match std::env::var("CNC_CAM").map(|s| parse_floats(&s)) {
        Ok(v) if v.len() >= 6 => (Vec3::new(v[0], v[1], v[2]), Vec3::new(v[3], v[4], v[5])),
        Ok(v) if v.len() >= 3 => (Vec3::new(v[0], v[1], v[2]), Vec3::new(v[0], 0.0, v[2] - 1.0)),
        _ => (Vec3::new(0.0, 900.0, 250.0), Vec3::ZERO),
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
    orbit.distance = (orbit.distance * (1.0 - scroll.delta.y * 0.1)).clamp(10.0, 3000.0);
    let dir = Vec3::new(orbit.pitch.cos() * orbit.yaw.sin(), orbit.pitch.sin(), orbit.pitch.cos() * orbit.yaw.cos());
    **tf = Transform::from_translation(orbit.target + dir * orbit.distance).looking_at(orbit.target, Vec3::Y);
}

fn draw_nav(mut gizmos: Gizmos, loaded: Res<Loaded>) {
    let hf = &loaded.scene.heightfield;
    let lift = |p: Vec2, up: f32| Vec3::new(p.x, hf.height_at_bevy(p.x, p.y) + up, p.y);
    let (min, max) = loaded.grid.bounds();
    let (min, max) = (min.to_vec2(), max.to_vec2());
    let corners = [min, Vec2::new(max.x, min.y), max, Vec2::new(min.x, max.y), min];
    gizmos.linestrip(corners.iter().map(|&c| lift(c, 3.0)), Color::srgb(1.0, 1.0, 1.0));

    // Path, densified so it follows the terrain.
    let mut pts = Vec::new();
    for w in loaded.path.windows(2) {
        let n = (w[0].distance(w[1]) / 8.0).ceil().max(1.0) as usize;
        pts.extend((0..n).map(|i| lift(w[0].lerp(w[1], i as f32 / n as f32), 4.0)));
    }
    pts.push(lift(*loaded.path.last().unwrap(), 4.0));
    gizmos.linestrip(pts, Color::srgb(0.1, 1.0, 1.0));
    for &w in &loaded.path {
        gizmos.sphere(Isometry3d::from_translation(lift(w, 4.0)), 3.0, Color::srgb(0.1, 1.0, 1.0));
    }

    for (i, start) in loaded.scene.start_positions.iter().enumerate() {
        let color = if i == 0 { Color::srgb(0.2, 0.5, 1.0) } else { Color::srgb(1.0, 0.25, 0.2) };
        gizmos.sphere(Isometry3d::from_translation(*start + Vec3::Y * 6.0), 10.0, color);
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

//! Plays the game's own animation clips on skinned units and buildings.
//!
//! - `CNC_UNITS="art_path[:mesh_suffix][=clip],..."`: what to show (defaults to a tank, an
//!   infantryman, a war factory and a command center's construction rig). `clip` is a name
//!   substring or a role (`idle`, `move`, `attack`, `death`, `build`); defaults to the first idle.
//! - `CNC_TIME=<seconds>`: freeze every clip at that time (for comparable screenshots).
//! - `CNC_SCREENSHOT=<png>` saves a screenshot after `CNC_SCREENSHOT_FRAMES` (default 400) frames and exits.

use std::collections::HashMap;
use std::path::PathBuf;

use bevy::animation::{AnimationClip, AnimationPlayer};
use bevy::mesh::skinning::SkinnedMeshInverseBindposes;
use bevy::prelude::*;
use bevy::render::view::screenshot::{Screenshot, save_to_disk};
use rts_proto::anim::{self, AntLibrary, ClipRole, Skeleton};
use rts_proto::{fb, fbassets};

const DEFAULT_UNITS: &str = "_rts/art/_gla/gu_mediumcannontank/gu_mediumcannontank=move,\
    _rts/art/_eur/eu_riflesoldier/eu_riflesoldier:_skn=idle,\
    _rts/art/_eur/es_warfactory/es_warfactory=dooropen,\
    _rts/art/_eur/es_commandcenter/es_commandcenterbld:_skn=build";

#[derive(Resource)]
struct Data {
    archive: fb::Archive,
    materials: fbassets::MaterialDb,
    library: AntLibrary,
}

#[derive(Resource)]
struct Shot {
    path: PathBuf,
    frames: u32,
}

/// Clip to start on an `AnimationPlayer` once it exists.
#[derive(Component)]
struct StartClip {
    node: AnimationNodeIndex,
}

struct Spec {
    art: String,
    mesh_suffix: String,
    clip: String,
}

fn parse_specs() -> Vec<Spec> {
    let raw = std::env::var("CNC_UNITS").unwrap_or_else(|_| DEFAULT_UNITS.to_owned());
    raw.split(',')
        .filter(|s| !s.trim().is_empty())
        .map(|s| {
            let (left, clip) = s.trim().split_once('=').unwrap_or((s.trim(), "idle"));
            let (art, suffix) = left.split_once(':').unwrap_or((left, ""));
            Spec { art: art.to_owned(), mesh_suffix: suffix.to_owned(), clip: clip.to_ascii_lowercase() }
        })
        .collect()
}

fn main() {
    let dir = std::env::var_os("CNC_DATA").map(PathBuf::from).expect("set CNC_DATA to the game's Data directory");
    let archive = fb::Archive::open(&dir).expect("open archive");
    let materials = fbassets::MaterialDb::build(&archive).expect("material db");
    let library = AntLibrary::load(&archive).expect("animation package");
    let mut app = App::new();
    app.add_plugins(DefaultPlugins)
        .insert_resource(Data { archive, materials, library })
        .insert_resource(ClearColor(Color::srgb(0.45, 0.55, 0.65)))
        .add_systems(Startup, setup)
        .add_systems(Update, start_clips);
    if let Some(path) = std::env::var_os("CNC_SCREENSHOT") {
        let frames = std::env::var("CNC_SCREENSHOT_FRAMES").ok().and_then(|f| f.parse().ok()).unwrap_or(400);
        app.insert_resource(Shot { path: path.into(), frames: frames + 30 }).add_systems(Update, screenshot);
    }
    app.run();
}

fn pick_clip<'a>(library: &'a AntLibrary, art: &str, want: &str) -> Option<&'a str> {
    let clips = library.clips_for_unit(art);
    let role = match want {
        "idle" => Some(ClipRole::Idle),
        "move" => Some(ClipRole::Move),
        "attack" => Some(ClipRole::Attack),
        "death" => Some(ClipRole::Death),
        "build" => Some(ClipRole::Build),
        _ => None,
    };
    match role {
        Some(r) => clips.iter().copied().find(|c| ClipRole::of(c) == r),
        None => clips.iter().copied().find(|c| c.to_ascii_lowercase().contains(want)),
    }
}

#[allow(clippy::too_many_arguments)]
fn setup(
    mut commands: Commands,
    data: Res<Data>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut mats: ResMut<Assets<StandardMaterial>>,
    mut images: ResMut<Assets<Image>>,
    mut bindposes: ResMut<Assets<SkinnedMeshInverseBindposes>>,
    mut clips: ResMut<Assets<AnimationClip>>,
    mut graphs: ResMut<Assets<AnimationGraph>>,
) {
    let specs = parse_specs();
    let spacing = 26.0;
    let width = (specs.len() as f32 - 1.0) * spacing;
    commands.spawn((
        Camera3d::default(),
        Transform::from_xyz(0.0, 26.0 + width * 0.25, 40.0 + width * 0.55).looking_at(Vec3::new(0.0, 3.0, 0.0), Vec3::Y),
    ));
    commands.spawn((
        DirectionalLight { illuminance: 9000.0, shadow_maps_enabled: true, ..default() },
        Transform::from_xyz(20.0, 40.0, 20.0).looking_at(Vec3::ZERO, Vec3::Y),
    ));
    commands.insert_resource(GlobalAmbientLight { brightness: 500.0, ..default() });
    commands.spawn((Mesh3d(meshes.add(Plane3d::default().mesh().size(400.0, 400.0))), MeshMaterial3d(mats.add(Color::srgb(0.35, 0.42, 0.28)))));

    let mut textures: HashMap<String, Handle<Image>> = HashMap::new();
    for (n, spec) in specs.iter().enumerate() {
        let unit = spec.art.as_str();
        let mesh_name = format!("{unit}{}_mesh", spec.mesh_suffix);
        let Some(skeleton) = anim::find_skeleton(&data.archive, unit).and_then(|s| Skeleton::load(&data.archive, &s).ok()) else {
            warn!("{unit}: no skeleton");
            continue;
        };
        let (Ok(set), Ok(skins)) = (fbassets::load_mesh_set(&data.archive, &mesh_name), anim::load_section_skins(&data.archive, &mesh_name)) else {
            warn!("{unit}: no mesh {mesh_name}");
            continue;
        };
        let diffuse = data.materials.mesh_diffuse(&data.archive, &mesh_name).unwrap_or_default();

        let x = n as f32 * spacing - width / 2.0;
        let root = commands.spawn((Transform::from_xyz(x, 0.0, 0.0), Visibility::default())).id();
        let joints = skeleton.spawn_joints(&mut commands, root);

        if let Some(clip_name) = pick_clip(&data.library, unit, &spec.clip) {
            match data.library.decode(clip_name) {
                Ok(clip) => {
                    let mapped = clip.tracks.iter().filter(|(j, _)| skeleton.bone(j).is_some()).count();
                    info!("{unit}: playing {clip_name} ({:?}, {:.2}s, {mapped}/{} tracks on skeleton)", clip.role, clip.duration, clip.tracks.len());
                    let handle = clips.add(clip.to_bevy(&skeleton));
                    let (graph, node) = AnimationGraph::from_clip(handle);
                    commands.entity(root).insert((AnimationPlayer::default(), AnimationGraphHandle(graphs.add(graph)), StartClip { node }));
                    skeleton.attach_animation(&mut commands, &joints, root);
                }
                Err(e) => warn!("{unit}: {clip_name}: {e:#}"),
            }
        } else {
            warn!("{unit}: no clip matching {}", spec.clip);
        }

        let skinned = skeleton.skinned_mesh(joints, &mut bindposes);
        for section in set.sections {
            let Some(skin) = skins.get(section.source_index).and_then(Option::as_ref) else { continue };
            let mut mesh = section.mesh;
            skin.apply(&mut mesh);
            let dir = unit.rsplit_once('/').map_or("", |(d, _)| d);
            let candidates = diffuse
                .get(section.material_index)
                .cloned()
                .flatten()
                .into_iter()
                .chain([format!("{dir}/{}_di", section.material.to_lowercase()), format!("{unit}_di")]);
            let texture = candidates.into_iter().find_map(|name| {
                if let Some(h) = textures.get(&name) {
                    return Some(h.clone());
                }
                let h = images.add(fbassets::load_texture(&data.archive, &name, true).ok()?);
                textures.insert(name, h.clone());
                Some(h)
            });
            commands.spawn((
                Mesh3d(meshes.add(mesh)),
                MeshMaterial3d(mats.add(StandardMaterial { base_color_texture: texture, perceptual_roughness: 0.7, ..default() })),
                skinned.clone(),
                Transform::default(),
                ChildOf(root),
            ));
        }
    }
}

fn start_clips(mut commands: Commands, mut players: Query<(Entity, &mut AnimationPlayer, &StartClip)>) {
    let freeze = std::env::var("CNC_TIME").ok().and_then(|t| t.parse::<f32>().ok());
    for (e, mut player, start) in &mut players {
        let active = player.play(start.node).repeat();
        if let Some(t) = freeze {
            active.seek_to(t).pause();
        }
        commands.entity(e).remove::<StartClip>();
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

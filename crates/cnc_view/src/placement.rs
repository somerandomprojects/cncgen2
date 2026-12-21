//! Placing a structure: its ghost follows the cursor over the build grid until it's placed. The
//! ghost shows what the simulation's placement rule (`cnc_sim::placement`) says of the spot, by
//! calling it, so the preview and the outcome agree. The ghost is what the original shows: the structure's white
//! see-through preview mesh over the 4 m build-grid cells its footprint covers (footage: green
//! cells, red where blocked; a ghost that can't go there tints red), a power producer's radius
//! ring, snapped so every cell is on the grid and turned in quarter turns (R), facing the camera to
//! begin with. Placing it sends a command to found the site.

use bevy::asset::RenderAssetUsages;
use bevy::mesh::skinning::SkinnedMeshInverseBindposes;
use bevy::mesh::{Indices, PrimitiveTopology};
use bevy::prelude::*;

use crate::placement_rules::{PlacementError, PlacementRejected, PlacementRules};

use super::GameData;
use super::client::{PLAYER, UiHovered, cursor_to_ground};
use super::construction::CELL;
use super::models::{ModelAssets, ModelLibrary, spawn_preview};
use crate::team_material::TeamMaterial;

/// `Rts.BuildGrid.ValidColor` and `Rts.BuildGrid.InvalidColor`, the defaults `CnC.exe` registers
/// (RGBA 0..1); `Game.cfg` leaves them alone.
const GRID_VALID: LinearRgba = LinearRgba::new(0.04, 0.8, 0.1, 0.8);
const GRID_INVALID: LinearRgba = LinearRgba::new(1.0, 0.0, 0.0, 0.65);
/// `RtsWorldUI.StructurePowerRangeColor` (`Game.cfg`).
const POWER_RANGE: LinearRgba = LinearRgba::new(1.0, 1.0, 1.0, 0.2);
/// The build-grid cell texture (`RtsUIIMSettingsAsset.BuildGridTextureAsset`) and the power
/// radius ring (`StructurePowerRadiusTextureAsset`) of `_rts/art/ui/immediatemode/rtsuiimmediatemodesettings`.
const GRID_TEXTURE: &str = "_rts/art/ui/immediatemode/build_grid_square";
const POWER_RING_TEXTURE: &str = "_rts/art/ui/immediatemode/powercirclering";
/// Cells sit this far above the ground, m.
const CELL_LIFT: f32 = 0.15;
/// A request from the HUD to start placing a structure for a builder.
#[derive(Message)]
pub struct StartPlacement {
    pub builder: Entity,
    pub structure: String,
}

/// The last placement of ours the simulation refused, and when (`Time<Real>` seconds), for the
/// HUD to say why.
#[derive(Resource, Default)]
pub struct Refused(pub Option<(PlacementError, f32)>);

/// Seconds the HUD tells of a refused placement.
pub const REFUSED_SHOWN: f32 = 3.0;

fn note_refusals(mut refused: ResMut<Refused>, mut rejected: MessageReader<PlacementRejected>, time: Res<Time<Real>>) {
    if let Some(r) = rejected.read().filter(|r| r.player == PLAYER).last() {
        refused.0 = Some((r.reason, time.elapsed_secs()));
    }
}

/// The structure currently following the cursor, if any.
#[derive(Resource, Default)]
pub struct Placement(pub Option<Placing>);

pub struct Placing {
    builder: Entity,
    structure: String,
    ghost: Entity,
    material: Handle<StandardMaterial>,
    /// Turned by this many quarter turns about +Y.
    quarter_turns: i32,
    /// Where the cursor is on the ground.
    cursor: Option<Vec2>,
    pub error: Option<PlacementError>,
    /// Build-grid cells under the ghost and whether each is open.
    pub cells: Vec<(Vec2, bool)>,
    grid: [Handle<Mesh>; 2],
}

impl Placing {
    /// Blueprint id of the structure.
    pub fn structure(&self) -> &str {
        &self.structure
    }

    pub fn valid(&self) -> bool {
        self.error.is_none()
    }
}

/// The world UI art placement draws with.
#[derive(Resource)]
struct PlacementArt {
    cell: Handle<Mesh>,
    valid: Handle<StandardMaterial>,
    invalid: Handle<StandardMaterial>,
    ring: Handle<StandardMaterial>,
}

pub fn plugin(app: &mut App) {
    app.init_resource::<Placement>()
        .init_resource::<Refused>()
        .add_message::<StartPlacement>()
        .add_systems(Update, note_refusals.in_set(super::ViewStep::Input))
        .add_systems(Startup, setup)
        .add_systems(Update, (start_placement, update_ghost, place_or_cancel).chain().in_set(super::ViewStep::Input));
}

fn setup(
    mut commands: Commands,
    data: Res<GameData>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut mats: ResMut<Assets<StandardMaterial>>,
    mut images: ResMut<Assets<Image>>,
) {
    let mut texture = |name: &str| match crate::fbassets::load_texture(&data.archive, name, true) {
        Ok(image) => Some(images.add(image)),
        Err(e) => {
            warn!("{name}: {e:#}");
            None
        }
    };
    let (grid, ring) = (texture(GRID_TEXTURE), texture(POWER_RING_TEXTURE));
    let overlay = |color: LinearRgba, texture: Option<Handle<Image>>| StandardMaterial {
        base_color: (color * super::client::OVERLAY_EXPOSURE).with_alpha(color.alpha).into(),
        base_color_texture: texture,
        alpha_mode: AlphaMode::Blend,
        unlit: true,
        double_sided: true,
        cull_mode: None,
        fog_enabled: false,
        depth_bias: 20.0,
        ..default()
    };
    commands.insert_resource(PlacementArt {
        cell: meshes.add(Plane3d::new(Vec3::Y, Vec2::splat(0.5))),
        valid: mats.add(overlay(GRID_VALID, grid.clone())),
        invalid: mats.add(overlay(GRID_INVALID, grid)),
        ring: mats.add(overlay(POWER_RANGE, ring)),
    });
}

/// The ghost: the structure's wireframe preview (`RtsStructurePreviewBlueprint`, `<art>_wire`),
/// drawn faintly additive so it reads as see-through white, brighter where its layers stack
/// (footage), pink where it can't go. A placed site shows it too until its builder starts (see
/// `sites`).
fn ghost_color(valid: bool) -> Color {
    if valid { Color::linear_rgb(0.08, 0.09, 0.11) } else { Color::linear_rgb(0.14, 0.04, 0.04) }
}

pub fn ghost_material(valid: bool) -> StandardMaterial {
    StandardMaterial {
        base_color: ghost_color(valid),
        alpha_mode: AlphaMode::Add,
        unlit: true,
        double_sided: true,
        cull_mode: None,
        fog_enabled: false,
        ..default()
    }
}

/// The model a structure's ghost shows: its wireframe preview where the data has one.
pub fn preview_key(data: &GameData, art: &str) -> String {
    let wire = format!("{art}_wire");
    if data.archive.res.contains_key(&format!("{wire}_mesh")) { wire } else { art.to_owned() }
}

/// `RtsProximateStructurePowerProducerData.PowerProducedRadius` of a structure's preview: the
/// radius the ghost of a power producer shows, m.
fn preview_power_radius(data: &GameData, art: &str) -> Option<f32> {
    use crate::ebx::{Ebx, Value};
    let ebx = Ebx::parse(&data.archive.read_ebx(&format!("{art}_wire")).ok()?).ok()?;
    ebx.instances
        .iter()
        .filter(|i| i.type_name == "RtsProximateStructurePowerProducerData")
        .find_map(|i| i.value.field("PowerProducedRadius").and_then(Value::as_f32))
        .filter(|r| *r > 0.0)
}

/// The camera's yaw turned to the nearest quarter turn a structure faces the viewer at: the
/// game's structures are modelled to be seen from a camera looking along their +Z (game -Z),
/// the way each level's start camera looks at its base.
pub fn facing_quarter_turns(camera_yaw: f32) -> i32 {
    ((camera_yaw + std::f32::consts::PI) / std::f32::consts::FRAC_PI_2).round() as i32
}

#[allow(clippy::too_many_arguments)]
fn start_placement(
    mut commands: Commands,
    mut requests: MessageReader<StartPlacement>,
    mut placement: ResMut<Placement>,
    data: Res<GameData>,
    art: Res<PlacementArt>,
    camera: Single<&super::client::RtsCamera>,
    mut library: ResMut<ModelLibrary>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut team_mats: ResMut<Assets<TeamMaterial>>,
    mut images: ResMut<Assets<Image>>,
    mut std_mats: ResMut<Assets<StandardMaterial>>,
    mut bindposes: ResMut<Assets<SkinnedMeshInverseBindposes>>,
) {
    for req in requests.read() {
        if let Some(old) = placement.0.take() {
            commands.entity(old.ghost).despawn();
        }
        let Some(path) = data.catalog.unit(&req.structure).and_then(|d| d.art_path.clone()) else { continue };
        let mut assets = ModelAssets { meshes: &mut meshes, materials: &mut team_mats, images: &mut images };
        let Some(model) = library.get(&data.archive, &data.materials, &preview_key(&data, &path), &mut assets) else { continue };
        let material = std_mats.add(ghost_material(true));
        let ghost = commands.spawn((Transform::default(), Visibility::Hidden, PlacementPreview)).id();
        spawn_preview(&mut commands, ghost, model, &mut bindposes, &material);
        let empty = || Mesh::new(PrimitiveTopology::TriangleList, RenderAssetUsages::default());
        let grid = [meshes.add(empty()), meshes.add(empty())];
        // Cells are laid out in world space, so they aren't children of the turned ghost.
        for (mesh, mat) in grid.iter().zip([&art.valid, &art.invalid]) {
            commands.spawn((
                Mesh3d(mesh.clone()),
                MeshMaterial3d(mat.clone()),
                Transform::default(),
                bevy::light::NotShadowCaster,
                GhostOf(ghost),
                PlacementPreview,
            ));
        }
        if let Some(radius) = preview_power_radius(&data, &path) {
            commands.spawn((
                Mesh3d(art.cell.clone()),
                MeshMaterial3d(art.ring.clone()),
                Transform::from_scale(Vec3::new(radius * 2.0, 1.0, radius * 2.0)),
                bevy::light::NotShadowCaster,
                GhostOf(ghost),
                PowerRing,
                PlacementPreview,
            ));
        }
        let quarter_turns = facing_quarter_turns(camera.yaw);
        placement.0 = Some(Placing {
            builder: req.builder,
            structure: req.structure.clone(),
            ghost,
            material,
            quarter_turns,
            cursor: None,
            error: None,
            cells: Vec::new(),
            grid,
        });
    }
}

/// A preview part that follows (and goes with) a ghost: its build-grid cells and power ring,
/// laid out in world space rather than as children of the turned ghost.
#[derive(Component)]
#[relationship(relationship_target = GhostParts)]
struct GhostOf(Entity);

/// The parts of a ghost, despawned with it however placement ends.
#[derive(Component)]
#[relationship_target(relationship = GhostOf, linked_spawn)]
struct GhostParts(Vec<Entity>);

/// Something placement draws: the ghost and its parts.
#[derive(Component)]
pub struct PlacementPreview;

#[derive(Component)]
struct PowerRing;

/// Ground-hugging quads for build-grid cells.
fn cells_mesh(data: &GameData, cells: impl Iterator<Item = Vec2>) -> Mesh {
    let (mut positions, mut uvs, mut indices) = (Vec::new(), Vec::new(), Vec::new());
    for c in cells {
        let base = positions.len() as u32;
        for (dx, dz, u, v) in [(-0.5, -0.5, 0.0, 0.0), (0.5, -0.5, 1.0, 0.0), (0.5, 0.5, 1.0, 1.0), (-0.5, 0.5, 0.0, 1.0)] {
            let p = c + Vec2::new(dx, dz) * CELL.to_f32();
            positions.push([p.x, data.terrain().height_at_bevy(p.x, p.y) + CELL_LIFT, p.y]);
            uvs.push([u, v]);
        }
        indices.extend([base, base + 2, base + 1, base, base + 3, base + 2]);
    }
    let normals = vec![[0.0, 1.0, 0.0]; positions.len()];
    Mesh::new(PrimitiveTopology::TriangleList, RenderAssetUsages::default())
        .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, positions)
        .with_inserted_attribute(Mesh::ATTRIBUTE_NORMAL, normals)
        .with_inserted_attribute(Mesh::ATTRIBUTE_UV_0, uvs)
        .with_inserted_indices(Indices::U32(indices))
}

/// What the simulation spawns, which the ghost's own entities never are.
type NotSim = (Without<crate::SimId>, Without<GhostOf>);

#[allow(clippy::too_many_arguments)]
fn update_ghost(
    mut placement: ResMut<Placement>,
    data: Res<GameData>,
    rules: PlacementRules,
    keys: Res<ButtonInput<KeyCode>>,
    pointer: Res<super::client::Pointer>,
    cam: Single<(&Camera, &GlobalTransform)>,
    mut ghosts: Query<(&mut Transform, &mut Visibility), NotSim>,
    mut parts: Query<(&GhostOf, &mut Transform, &mut Visibility, Has<PowerRing>), Without<crate::SimId>>,
    mut std_mats: ResMut<Assets<StandardMaterial>>,
    mut meshes: ResMut<Assets<Mesh>>,
) {
    let Some(placing) = placement.0.as_mut() else { return };
    if keys.just_pressed(KeyCode::KeyR) {
        placing.quarter_turns = (placing.quarter_turns + 1).rem_euclid(4);
    }
    let Ok((mut tf, mut vis)) = ghosts.get_mut(placing.ghost) else { return };
    let (camera, cam_tf) = *cam;
    let hit = pointer.pos.and_then(|c| cursor_to_ground(data.terrain(), camera, cam_tf, c));
    let show = |on: bool, vis: &mut Visibility| *vis = if on { Visibility::Visible } else { Visibility::Hidden };
    placing.cursor = hit.map(|p| p.xz());
    let Some(p) = hit else {
        show(false, &mut vis);
        for (owner, _, mut part_vis, _) in &mut parts {
            if owner.0 == placing.ghost {
                show(false, &mut part_vis);
            }
        }
        return;
    };
    let check = rules.check(PLAYER, &placing.structure, crate::num::Vec2n::from_vec2(p.xz()), placing.quarter_turns, 0, &[]);
    *tf = Transform::from_translation(data.ground_n(check.at).to_vec3()).with_rotation(Quat::from_rotation_y(check.yaw().0.to_f32()));
    show(true, &mut vis);
    placing.error = check.error;
    let cells: Vec<(Vec2, bool)> = check.cells.iter().map(|(c, open)| (c.to_vec2(), *open)).collect();
    if cells != placing.cells {
        for (mesh, open) in placing.grid.iter().zip([true, false]) {
            if let Some(mut m) = meshes.get_mut(mesh) {
                *m = cells_mesh(&data, cells.iter().filter(|(_, o)| *o == open).map(|(c, _)| *c));
            }
        }
        placing.cells = cells;
    }
    for (owner, mut part_tf, mut part_vis, ring) in &mut parts {
        if owner.0 != placing.ghost {
            continue;
        }
        show(true, &mut part_vis);
        if ring {
            part_tf.translation = tf.translation + Vec3::Y * CELL_LIFT;
        }
    }
    if let Some(mut material) = std_mats.get_mut(&placing.material) {
        material.base_color = ghost_color(placing.valid());
    }
}

fn place_or_cancel(
    mut commands: Commands,
    mut placement: ResMut<Placement>,
    mouse: Res<ButtonInput<MouseButton>>,
    keys: Res<ButtonInput<KeyCode>>,
    ui: Res<UiHovered>,
    ids: Query<&crate::SimId>,
    mut queue: ResMut<crate::CommandQueue>,
) {
    let Some(placing) = placement.0.as_ref() else { return };
    let close = |commands: &mut Commands, ghost: Entity| commands.entity(ghost).despawn();
    if mouse.just_pressed(MouseButton::Right) || keys.just_pressed(KeyCode::Escape) {
        let placing = placement.0.take().expect("checked above");
        close(&mut commands, placing.ghost);
        return;
    }
    if !mouse.just_pressed(MouseButton::Left) || ui.0 || !placing.valid() {
        return;
    }
    let Some(at) = placing.cursor else { return };
    let placing = placement.0.take().expect("checked above");
    close(&mut commands, placing.ghost);
    let Ok(&builder) = ids.get(placing.builder) else { return };
    let (structure, quarter_turns) = (placing.structure, placing.quarter_turns);
    queue.push(crate::SimCommand::player(
        PLAYER,
        crate::CommandKind::FoundSite { builder, structure, at: crate::num::Vec2n::from_vec2(at), quarter_turns },
    ));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_ghost_faces_the_camera_the_way_start_cameras_see_structures() {
        // A camera looking along Bevy -Z (yaw π, game +Z like the horde map's start cameras)
        // sees structures at identity; one looking along Bevy +Z (yaw 0) turned half round.
        assert_eq!(facing_quarter_turns(std::f32::consts::PI).rem_euclid(4), 0);
        assert_eq!(facing_quarter_turns(0.0).rem_euclid(4), 2);
        assert_eq!(facing_quarter_turns(std::f32::consts::FRAC_PI_2 + 0.3).rem_euclid(4), 3);
    }
}

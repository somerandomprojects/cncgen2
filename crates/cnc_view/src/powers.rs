//! Aiming the local player's powers: a HUD button starts targeting, the power's rings follow the
//! cursor, and a click on open ground fires it by command. Also draws what fired powers leave
//! (lingering areas) and loads their models and effects ahead of the strike.

use bevy::ecs::system::SystemParam;
use bevy::prelude::*;

use super::client::{PLAYER, Pointer, UiHovered, cursor_to_ground};
use super::effects::{EffectAssets, EffectLibrary};
use super::models::{ModelAssets, ModelLibrary};
use super::players::{Experience, Players, rank_of};
use super::units::{PlayerId, Structure, Unit};
use super::upgrades::Researched;
use super::{CommandKind, CommandQueue, GameData, SimCommand, ViewStep};
use crate::team_material::TeamMaterial;
use crate::weapon_visuals::Resolver;
use cnc_sim::powers::data::{Affects, Behaviour};
use cnc_sim::powers::effects::{DEPLOY_EFFECT, DRONE_EFFECT, DRONE_HIT, FALLBACK_DETONATION, VFX, bombing_effect, projectile_visual};
pub use cnc_sim::powers::*;

/// A request from the HUD to start targeting power `index`.
#[derive(Message)]
pub struct ActivatePower(pub usize);

/// The power following the cursor, waiting for a target.
#[derive(Resource, Default)]
pub struct Targeting(pub Option<usize>);

pub fn plugin(app: &mut App) {
    app.init_resource::<Targeting>()
        .add_message::<ActivatePower>()
        .add_systems(Update, (begin_targeting, target).chain().in_set(ViewStep::Input))
        .add_systems(Update, preload.in_set(ViewStep::React))
        .add_systems(Update, (draw_cursor, draw_areas).in_set(ViewStep::Presentation));
}

fn begin_targeting(mut requests: MessageReader<ActivatePower>, mut targeting: ResMut<Targeting>, powers: Res<Powers>, experience: Res<Experience>) {
    let rank = rank_of(experience.0[PLAYER.index()]);
    for ActivatePower(i) in requests.read() {
        if powers.of(PLAYER).get(*i).is_some_and(|p| p.ready(rank)) {
            targeting.0 = Some(*i);
        }
    }
}

/// While targeting, a left click on the ground fires the power (outside the enemy's exclusion
/// zones); right click or Esc cancels.
#[allow(clippy::too_many_arguments)]
fn target(
    mut targeting: ResMut<Targeting>,
    powers: Res<Powers>,
    experience: Res<Experience>,
    mouse: Res<ButtonInput<MouseButton>>,
    keys: Res<ButtonInput<KeyCode>>,
    hovered: Res<UiHovered>,
    data: Res<GameData>,
    pointer: Res<Pointer>,
    cam: Single<(&Camera, &GlobalTransform)>,
    mut queue: ResMut<CommandQueue>,
    zones: PowerZones,
) {
    let Some(index) = targeting.0 else {
        return;
    };
    let lost = !powers.of(PLAYER).get(index).is_some_and(|p| p.ready(rank_of(experience.0[PLAYER.index()])));
    if lost || mouse.just_pressed(MouseButton::Right) || keys.just_pressed(KeyCode::Escape) {
        targeting.0 = None;
        return;
    }
    if !mouse.just_pressed(MouseButton::Left) || hovered.0 {
        return;
    }
    let (camera, cam_tf) = *cam;
    let Some(at) = pointer.pos.and_then(|c| cursor_to_ground(data.terrain(), camera, cam_tf, c)) else {
        return;
    };
    if !zones.lands(at) {
        return;
    }
    queue.push(SimCommand::player(PLAYER, CommandKind::FirePower { player: PLAYER, slot: index as u32, at: crate::num::Vec3n::from_vec3(at) }));
    targeting.0 = None;
}

/// Where the player's powers can land.
#[derive(SystemParam)]
pub struct PowerZones<'w, 's> {
    data: Res<'w, GameData>,
    researched: Res<'w, Researched>,
    players: Res<'w, Players>,
    structures: Query<'w, 's, (&'static crate::pose::Pose, &'static PlayerId, &'static Unit), With<Structure>>,
}

impl PowerZones<'_, '_> {
    /// Whether a power of the player's may land at `at` (outside the enemy's exclusion zones).
    pub fn lands(&self, at: Vec3) -> bool {
        !baffled(crate::num::Vec2n::from_vec2(at.xz()), &exclusion_zones(&self.data, &self.researched, &self.players, PLAYER, &self.structures))
    }
}

/// Targeting ring of the power's cursor diameter and effect radius under the mouse.
fn draw_cursor(
    powers: Res<Powers>,
    targeting: Res<Targeting>,
    data: Res<GameData>,
    mut gizmos: Gizmos,
    pointer: Res<Pointer>,
    cam: Single<(&Camera, &GlobalTransform)>,
    researched: Res<Researched>,
    players: Res<Players>,
    structures: Query<(&crate::pose::Pose, &PlayerId, &Unit), With<Structure>>,
) {
    let Some(power) = targeting.0.and_then(|i| powers.of(PLAYER).get(i)) else {
        return;
    };
    let flat = Quat::from_rotation_x(std::f32::consts::FRAC_PI_2);
    for (centre, radius) in exclusion_zones(&data, &researched, &players, PLAYER, &structures) {
        let at = data.ground_n(centre).to_vec3() + Vec3::Y * 0.5;
        gizmos.circle(Isometry3d::new(at, flat), radius.to_f32(), Color::srgba(0.6, 0.1, 0.9, 0.8));
    }
    let (camera, cam_tf) = *cam;
    let Some(at) = pointer.pos.and_then(|c| cursor_to_ground(data.terrain(), camera, cam_tf, c)) else {
        return;
    };
    let tier = power.tier();
    gizmos.circle(Isometry3d::new(at + Vec3::Y * 0.5, flat), tier.data.cursor_diameter.max(10.0) * 0.5, Color::srgb(1.0, 0.3, 0.2));
    gizmos.circle(Isometry3d::new(at + Vec3::Y * 0.5, flat), tier.data.radius.max(5.0), Color::srgba(1.0, 0.6, 0.2, 0.6));
}

/// While a launched power waits out its delay, its models and effects load, so nothing decodes or
/// uploads on the tick it strikes.
#[allow(clippy::too_many_arguments)]
fn preload(
    mut launches: MessageReader<Launch>,
    data: Res<GameData>,
    mut effects: ResMut<EffectLibrary>,
    mut library: ResMut<ModelLibrary>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut images: ResMut<Assets<Image>>,
    mut materials: ResMut<Assets<super::effects::ParticleMaterial>>,
    mut team_mats: ResMut<Assets<TeamMaterial>>,
) {
    for launch in launches.read() {
        let mut names: Vec<String> = vec![format!("{VFX}{FALLBACK_DETONATION}")];
        let mut arts: Vec<String> = Vec::new();
        match &launch.behaviour {
            Behaviour::Bombard { shots, .. } | Behaviour::Superweapon { shots, .. } => {
                let mut resolver = effects.names().map(|i| Resolver::new(&data.archive, i));
                for shot in shots {
                    let visual = projectile_visual(&mut resolver, shot);
                    names.extend(visual.trail.into_iter().chain(visual.detonation));
                    arts.extend(visual.mesh.or_else(|| shot.art.clone()));
                }
            }
            Behaviour::AirRaid { aircraft, .. } => {
                names.push(bombing_effect(aircraft.as_deref()));
                arts.extend(aircraft.clone());
            }
            Behaviour::Drone { art, .. } => {
                names.extend([format!("{VFX}{DRONE_EFFECT}"), format!("{VFX}{DRONE_HIT}")]);
                arts.extend(art.clone());
            }
            Behaviour::Deploy { .. } => names.push(format!("{VFX}{DEPLOY_EFFECT}")),
            Behaviour::Area { .. } => {}
        }
        let mut assets = EffectAssets { meshes: &mut meshes, images: &mut images, materials: &mut materials };
        for name in names {
            effects.get(&data.archive, &name, &mut assets);
        }
        let mut assets = ModelAssets { meshes: &mut meshes, materials: &mut team_mats, images: &mut images };
        for art in arts {
            library.get(&data.archive, &data.materials, &art, &mut assets);
        }
    }
}

/// A ring at the edge of each lingering area, pulsing inward; green for buffs, orange for harm.
fn draw_areas(mut gizmos: Gizmos, time: Res<Time>, areas: Query<(&Transform, &Area)>) {
    let flat = Quat::from_rotation_x(std::f32::consts::FRAC_PI_2);
    let pulse = (time.elapsed_secs() * 0.8).fract();
    for (tf, area) in &areas {
        let color = match area.affects {
            Affects::Allies => Color::srgb(0.3, 1.0, 0.5),
            Affects::Enemies => Color::srgb(1.0, 0.5, 0.15),
        };
        let at = Isometry3d::new(tf.translation + Vec3::Y * 0.8, flat);
        let radius = area.radius.to_f32();
        gizmos.circle(at, radius, color);
        gizmos.circle(at, radius * (1.0 - pulse), color.with_alpha(1.0 - pulse));
    }
}

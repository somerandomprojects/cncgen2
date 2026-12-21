//! Weapon fire and impact visuals from the blueprints: muzzle effects at each barrel, projectiles
//! with their trail (and mesh where they have one), and the detonation effect where they land — or,
//! for the many weapons without one, the game's surface impact for the weapon class and what was hit.
//!
//! Barrels are the weapon components carrying a weapon's name. Most ride a skeleton bone (a property
//! connection drives the component's transform with it: `FX_MuzzleFlash`, a rocket pod's tube), so
//! shots leave from where the animated, turret-turned bone is; the rest sit at their component's
//! place on the unit.

use bevy::prelude::*;

use super::effects::{SpawnEffect, facing};
use super::models::{ModelAssets, ModelLibrary};
use super::units::{PlayerId, Unit};
use super::{GameData, ViewGround, ViewStep};
use crate::materials::{Material, MaterialGrid};
use crate::num::Vec3n;
use crate::pose::Pose;
use crate::team_material::TeamMaterial;
use crate::weapon_visuals::WeaponVisual;
pub use cnc_sim::weapon_fx::*;

pub fn plugin(app: &mut App) {
    app.add_systems(Update, preload.in_set(ViewStep::React))
        .add_systems(Update, (weapon_test, fire_visuals, impact_visuals, fire_screenshots).chain().in_set(ViewStep::Presentation))
        .add_systems(Update, aim_barrels.in_set(ViewStep::Presentation))
        .init_resource::<Surfaces>();
}

/// The level's material grid and what is known of the materials of what projectiles hit.
#[derive(Resource, Default)]
pub struct Surfaces {
    /// Read once the effect name index is there.
    grid: Option<Option<MaterialGrid>>,
    /// Structure materials (from their physics resources) by blueprint.
    structures: std::collections::HashMap<String, Option<Material>>,
}

impl Surfaces {
    /// The level's material grid, read on first use.
    pub fn grid(&mut self, data: &GameData, view: &super::ViewData, names: &crate::blueprint::NameIndex) -> Option<&MaterialGrid> {
        self.grid
            .get_or_insert_with(|| {
                MaterialGrid::load(&data.archive, names, &view.level.name).map_err(|e| warn!("material grid of {}: {e:#}", view.level.name)).ok()
            })
            .as_ref()
    }

    /// The material of a unit type's body: its entity's, else its physics resource's.
    pub fn of(&mut self, data: &GameData, def: &str) -> Option<Material> {
        let unit = data.catalog.unit(def)?;
        if unit.material.is_some() {
            return unit.material;
        }
        let art = unit.art_path.as_deref()?;
        *self.structures.entry(def.to_owned()).or_insert_with(|| {
            let (_, res) = data.archive.read_res(&format!("{art}_physics_0_win32")).ok()?;
            let flags = crate::materials::physics_resource_pair(&res)?;
            crate::materials::PhysicsMaterials::shared(&data.archive).of_flags(&data.archive, flags)
        })
    }
}

/// Loads the effects and projectile meshes of each unit type's weapons as the simulation reads
/// them, so nothing decodes or uploads mid-battle.
#[allow(clippy::too_many_arguments)]
fn preload(
    fx: Res<WeaponFx>,
    data: Res<GameData>,
    mut library: ResMut<super::effects::EffectLibrary>,
    models: Option<ResMut<ModelLibrary>>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut images: ResMut<Assets<Image>>,
    mut materials: ResMut<Assets<super::effects::ParticleMaterial>>,
    mut team_mats: ResMut<Assets<TeamMaterial>>,
    view: Res<super::ViewData>,
    names: Option<Res<super::effects::AssetNames>>,
    mut surfaces: ResMut<Surfaces>,
    mut seen: Local<std::collections::HashSet<String>>,
    mut generic: Local<bool>,
) {
    let mut effects: Vec<String> = Vec::new();
    if !*generic && let Some(index) = names.as_ref().and_then(|n| n.0.as_ref()) {
        *generic = true;
        effects.extend(surfaces.grid(&data, &view, index).iter().flat_map(|g| g.effects().map(str::to_owned)));
        effects.push(FALLBACK_TRAIL.to_owned());
    }
    let mut projectile_meshes = Vec::new();
    for (def, visuals) in &fx.units {
        if !seen.insert(def.clone()) {
            continue;
        }
        for v in visuals.values() {
            effects.extend(v.fire_effects().map(|f| f.effect.clone()));
            for p in v.shots().filter_map(|s| s.projectile.as_ref()) {
                effects.extend(p.trail.iter().chain(&p.detonation).cloned());
                projectile_meshes.extend(p.mesh.clone());
            }
        }
    }
    let mut assets = super::effects::EffectAssets { meshes: &mut meshes, images: &mut images, materials: &mut materials };
    for name in effects {
        library.get(&data.archive, &name, &mut assets);
    }
    if let Some(mut models) = models {
        let mut assets = ModelAssets { meshes: &mut meshes, materials: &mut team_mats, images: &mut images };
        for mesh in projectile_meshes {
            models.get(&data.archive, &data.materials, &mesh, &mut assets);
        }
    }
}

/// Elevation (radians above horizontal) a gun at the origin aims at `to` with: along the line for
/// direct fire; for a shell falling at `drop` m/s² flying at `speed`, up the arc the shot takes
/// (`combat` lifts it `drop·T²/8` at the middle of a flight of `T`, so it leaves at slope `4·arc/d`
/// above the line).
fn elevation(to: Vec3, drop: f32, speed: f32) -> f32 {
    let distance = to.length();
    let flight = distance / speed.max(1.0);
    let arc = (drop * flight * flight / 8.0).min(80.0);
    let dir = to.normalize_or(Vec3::NEG_Z) + Vec3::Y * (4.0 * arc / distance.max(1.0));
    dir.y.atan2(dir.xz().length())
}

/// One frame of a pitch drive: toward `want` (clamped to the mount's limits) at most `step`.
fn drive_pitch(current: f32, want: f32, step: f32, (min, max): (f32, f32)) -> f32 {
    let want = want.clamp(min, max);
    current + (want - current).clamp(-step, step)
}

/// Barrels (`Pitch` bones) elevate toward the attack target within the turret's pitch limits and
/// rate (`TurretSMCData`), and level out without one.
fn aim_barrels(
    time: Res<Time>,
    data: Res<GameData>,
    fx: Res<WeaponFx>,
    units: Query<(&Transform, &Unit, Option<&super::units::AttackTarget>, Option<&super::units::Weapons>)>,
    mut bones: Query<(&mut super::models::PitchBone, &mut Transform, &GlobalTransform), Without<Unit>>,
) {
    for (mut bone, mut tf, pose) in &mut bones {
        let Ok((unit_tf, unit, attack, weapons)) = units.get(bone.unit) else { continue };
        let Some(turret) = data.catalog.unit(&unit.def).and_then(|d| d.turret.as_ref()) else { continue };
        let target = attack.and_then(|a| a.0).and_then(|e| units.get(e).ok());
        let want = match (target, *pose != GlobalTransform::IDENTITY) {
            (Some((target_tf, target_unit, ..)), true) => {
                let aim = target_tf.translation + Vec3::Y * target_unit.height.to_f32() * 0.5;
                let weapon = weapons.and_then(|w| w.0.first());
                let drop = weapon.map_or(0.0, |w| fx.drop(&unit.def, &w.def.name).to_f32());
                let speed = weapon.map_or(400.0, |w| w.stats.projectile_speed.to_f32());
                elevation(unit_tf.rotation.inverse() * (aim - pose.translation()), drop, speed)
            }
            _ => 0.0,
        };
        let limits = (turret.pitch_min_deg.to_radians(), turret.pitch_max_deg.to_radians());
        let speed = if turret.pitch_speed_deg > 0.0 { turret.pitch_speed_deg.to_radians() } else { 1.5 };
        bone.pitch = drive_pitch(bone.pitch, want, speed * time.delta_secs(), limits);
        tf.rotation = bone.bind * Quat::from_rotation_x(bone.pitch);
    }
}

/// Whether a weapon throws flame (by its name and the names of its effects): all muzzle effect.
fn is_flame(weapon: &str, visual: Option<&WeaponVisual>) -> bool {
    let projectile = visual.and_then(WeaponVisual::projectile);
    let mut names = visual.into_iter().flat_map(|v| v.fire_effects().map(|f| f.effect.as_str())).chain(projectile.and_then(|p| p.trail.as_deref()));
    weapon.to_ascii_lowercase().contains("flame") || names.any(|n| n.rsplit('/').next().unwrap_or(n).contains("flame"))
}

/// Muzzle effects, the projectile's trail and its mesh.
#[allow(clippy::too_many_arguments)]
fn fire_visuals(
    mut commands: Commands,
    mut fired: MessageReader<WeaponFired>,
    fx: Res<WeaponFx>,
    data: Res<GameData>,
    models: Option<ResMut<ModelLibrary>>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut team_mats: ResMut<Assets<TeamMaterial>>,
    mut images: ResMut<Assets<Image>>,
    mut bindposes: ResMut<Assets<bevy::mesh::skinning::SkinnedMeshInverseBindposes>>,
    mut effects: MessageWriter<SpawnEffect>,
    alive: Query<(), With<Transform>>,
) {
    let mut models = models;
    for shot in fired.read() {
        let visual = fx.visual(&shot.unit, &shot.weapon);
        let barrel = visual.and_then(|v| v.barrels.get(shot.launch.barrel as usize));
        let aim = facing(shot.dir.to_vec3());
        let fire = barrel.filter(|b| b.per_projectile || shot.launch.first).map_or(&[][..], |b| &b.fire);
        for fire in fire {
            let at = Transform::from_translation(shot.mount.to_vec3() + aim * fire.offset).with_rotation(aim * fire.rotation);
            effects.write(SpawnEffect { pose: Pose::from_transform(&at), ..SpawnEffect::at(fire.effect.clone(), Vec3n::ZERO).owned_by(shot.team) });
        }
        let projectile = barrel.and_then(|b| b.shots.get(shot.launch.shot as usize)?.projectile.as_ref());
        let mesh = projectile.and_then(|p| p.mesh.as_deref());
        let trail = match projectile {
            Some(p) if p.trail_chance > 0 => p.trail.clone(),
            _ => None,
        };
        // Flamethrowers are all muzzle effect; anything else without art gets a tracer.
        let trail = trail.or_else(|| (mesh.is_none() && !is_flame(&shot.weapon, visual)).then(|| FALLBACK_TRAIL.to_owned()));
        if let Some(trail) = trail {
            effects.write(SpawnEffect::at(trail, shot.at).following(shot.projectile).owned_by(shot.team));
        }
        // A shell that hit at once has no body to dress.
        if let (Some(mesh), Some(models), true) = (mesh, models.as_mut(), alive.contains(shot.projectile)) {
            let mut assets = ModelAssets { meshes: &mut meshes, materials: &mut team_mats, images: &mut images };
            if let Some(model) = models.get(&data.archive, &data.materials, mesh, &mut assets) {
                super::models::spawn_model(&mut commands, shot.projectile, model, shot.team, &mut bindposes);
            }
        }
    }
}

/// The projectile's detonation effect, else the material grid's impact for its material against
/// what it hit (the ground is the default material); a projectile without a material plays none.
fn impact_visuals(
    mut impacts: MessageReader<ProjectileImpact>,
    fx: Res<WeaponFx>,
    data: Res<GameData>,
    mut surfaces: ResMut<Surfaces>,
    targets: Query<&Unit>,
    mut effects: MessageWriter<SpawnEffect>,
) {
    for hit in impacts.read() {
        let projectile = fx.shot(&hit.unit, &hit.weapon, hit.launch.barrel, hit.launch.shot).and_then(|s| s.projectile.as_ref());
        let surface = targets.get(hit.target).ok().and_then(|u| surfaces.of(&data, &u.def));
        let name = projectile.and_then(|p| p.detonation.clone()).or_else(|| {
            let material = projectile?.material?;
            surfaces.grid.as_ref()?.as_ref()?.impact(Some(material), surface).map(str::to_owned)
        });
        if let Some(name) = name {
            effects.write(SpawnEffect::at(name, hit.at));
        }
    }
}

/// `CNC_FIRE_SHOTS=10,30,90` (with `CNC_SCREENSHOT`): screenshots that many frames after the first
/// shot after `CNC_FIRE_AFTER` seconds, the camera closed in on the shooter (unattended checks of
/// muzzle flashes, tracers and impacts).
fn fire_screenshots(
    mut commands: Commands,
    target: Res<crate::ScreenTarget>,
    time: Res<Time>,
    frame: Res<bevy::diagnostic::FrameCount>,
    mut fired: MessageReader<WeaponFired>,
    mut camera: Query<&mut super::control::RtsCamera>,
    mut first: Local<Option<u32>>,
) {
    let (Ok(spec), Some(path)) = (std::env::var("CNC_FIRE_SHOTS"), std::env::var_os("CNC_SCREENSHOT")) else { return };
    let after = std::env::var("CNC_FIRE_AFTER").ok().and_then(|s| s.parse::<f32>().ok()).unwrap_or(0.0);
    if first.is_none()
        && time.elapsed_secs() >= after
        && let Some(shot) = fired.read().last()
    {
        *first = Some(frame.0);
        // The weapon test frames its own shots.
        let test = std::env::var_os("CNC_WEAPON_TEST").is_some();
        for mut cam in camera.iter_mut().filter(|_| !test) {
            cam.focus = shot.at.to_vec3() + shot.dir.to_vec3().with_y(0.0).normalize_or_zero() * 15.0;
            cam.distance = 70.0;
        }
    }
    let Some(start) = *first else { return };
    for offset in spec.split(',').filter_map(|s| s.trim().parse::<u32>().ok()) {
        if frame.0 == start + offset {
            let path = std::path::PathBuf::from(&path);
            let out = path.with_file_name(format!("{}_f{offset}.png", path.file_stem().unwrap_or_default().to_string_lossy()));
            commands.spawn(target.screenshot()).observe(bevy::render::view::screenshot::save_to_disk(out));
        }
    }
}

/// A visual-only shell from [`weapon_test`].
#[derive(Component)]
struct TestShell {
    unit: String,
    weapon: String,
    velocity: Vec3,
    drop: f32,
    left: f32,
}

/// `CNC_WEAPON_TEST=<unit blueprint>[,<unit>...]`: every two seconds each unit's weapons fire across
/// the camera focus (left to right on screen) at the ground, one row per weapon; the camera closes in
/// unless `CNC_CAMERA` is set.
#[allow(clippy::too_many_arguments)]
fn weapon_test(
    mut commands: Commands,
    time: Res<Time>,
    mut fx: ResMut<WeaponFx>,
    data: Res<GameData>,
    mut camera: Query<&mut super::control::RtsCamera>,
    mut shells: Query<(Entity, &mut Transform, &mut TestShell)>,
    mut fired: MessageWriter<WeaponFired>,
    mut impacts: MessageWriter<ProjectileImpact>,
    mut next: Local<f32>,
    mut loaded: Local<bool>,
) {
    let Ok(spec) = std::env::var("CNC_WEAPON_TEST") else { return };
    let dt = time.delta_secs();
    for (e, mut tf, mut shell) in &mut shells {
        shell.velocity.y -= shell.drop * dt;
        let step = shell.velocity * dt;
        tf.translation += step;
        tf.rotation = super::effects::facing(step);
        shell.left -= dt;
        if shell.left <= 0.0 {
            impacts.write(ProjectileImpact {
                unit: shell.unit.clone(),
                weapon: shell.weapon.clone(),
                launch: Launch::default(),
                at: Vec3n::from_vec3(tf.translation),
                target: Entity::PLACEHOLDER,
            });
            commands.entity(e).despawn();
        }
    }
    let units: Vec<String> = spec.split(',').map(|u| u.trim().to_ascii_lowercase()).filter(|u| !u.is_empty()).collect();
    if !*loaded {
        *loaded = true;
        fx.pending.extend(units.iter().cloned());
        return;
    }
    if time.elapsed_secs() < *next {
        return;
    }
    let first = *next == 0.0;
    *next = time.elapsed_secs() + 2.0;
    let Ok(mut cam) = camera.single_mut() else { return };
    if first && std::env::var_os("CNC_CAMERA").is_none() {
        cam.distance = 60.0;
    }
    let (right, up_screen) = super::control::screen_axes(cam.yaw);
    let rows: Vec<(&String, &String)> =
        units.iter().flat_map(|u| fx.units.get(u).into_iter().flat_map(move |w| w.keys().map(move |k| (u, k)))).collect();
    for (i, (unit, weapon)) in rows.iter().enumerate() {
        let row = cam.focus + up_screen * (i as f32 - (rows.len() as f32 - 1.0) / 2.0) * 8.0;
        let from = data.ground(row - right * 18.0) + Vec3::Y * 2.0;
        let to = data.ground(row + right * 18.0);
        let speed = fx.shot(unit, weapon, 0, 0).map_or(100.0, |s| s.speed.max(20.0));
        let drop = fx.drop(unit, weapon).to_f32();
        let flight = from.distance(to) / speed;
        // Aim so the shell falls onto the target.
        let velocity = (to - from) / flight + Vec3::Y * drop * flight / 2.0;
        let projectile = commands
            .spawn((
                Transform::from_translation(from),
                Visibility::default(),
                TestShell { unit: (*unit).clone(), weapon: (*weapon).clone(), velocity, drop, left: flight },
            ))
            .id();
        fired.write(WeaponFired {
            unit: (*unit).clone(),
            weapon: (*weapon).clone(),
            launch: Launch { first: true, ..Launch::default() },
            team: PlayerId(0),
            mount: Vec3n::from_vec3(from),
            at: Vec3n::from_vec3(from),
            dir: Vec3n::from_vec3(velocity.normalize()),
            projectile,
        });
    }
}

#[cfg(test)]
mod pitch_tests {
    use super::*;

    #[test]
    fn direct_fire_aims_along_the_line() {
        let e = elevation(Vec3::new(0.0, 10.0, -10.0), 0.0, 400.0);
        assert!((e - std::f32::consts::FRAC_PI_4).abs() < 1e-5);
        assert!(elevation(Vec3::new(30.0, -3.0, 0.0), 0.0, 400.0) < 0.0);
    }

    #[test]
    fn lobbed_shells_leave_up_their_arc() {
        // 100 m at 50 m/s: 2 s of flight, falling at 10 m/s² peaks 5 m up, leaving at slope 0.2.
        let e = elevation(Vec3::new(0.0, 0.0, -100.0), 10.0, 50.0);
        assert!((e - 0.2f32.atan()).abs() < 1e-5);
    }

    #[test]
    fn pitch_drive_is_rate_and_limit_bound() {
        assert_eq!(drive_pitch(0.0, 1.0, 0.25, (-1.0, 2.0)), 0.25);
        assert_eq!(drive_pitch(0.5, -1.0, 0.25, (-1.0, 2.0)), 0.25);
        assert_eq!(drive_pitch(0.0, 0.1, 0.25, (-1.0, 2.0)), 0.1);
        assert_eq!(drive_pitch(0.0, 1.0, 5.0, (-0.2, 0.4)), 0.4);
        assert_eq!(drive_pitch(0.0, -1.0, 5.0, (-0.2, 0.4)), -0.2);
    }
}

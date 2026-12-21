//! What fired powers do in the world: falling projectiles, air raids, lingering areas, drones,
//! deployments and superweapons. The projectiles, aircraft and drones are drawn with their own
//! models (their [`Look`]) and the game's trail, detonation and bombing effects.

use bevy::prelude::*;

use crate::num::{Angle, Num, Vec2n, Vec3n};
use crate::pose::{Pose, yaw_facing};

use super::Launch;
use super::data::{Affects, Behaviour, DamageBand, Shot, StatusEffect, Timed};
use crate::blueprint::UnitKind;
use crate::effects::{AssetNames, SpawnEffect};
use crate::fog::Reveal;
use crate::models::{Look, Models};
use crate::players::{PlayerId, Players};
use crate::status::{Status, armor_mult};
use crate::units::{Health, Unit, spawn_unit};
use crate::weapon_visuals::{ProjectileVisual, Resolver};
use crate::{DT, GameData, Nav, SimId, SimIds, Step, ticks};

pub const VFX: &str = "_rts/art/vfx/common_vfx/";
/// Detonation for strikes whose blueprint names none (authored for about 8 m).
pub const FALLBACK_DETONATION: &str = "weapons/impact/dirt/fx_artilleryhit_dirt";
pub const DEPLOY_EFFECT: &str = "_apa/au_lightcasteraircraft/fx_forwarddeployment";
pub const DRONE_EFFECT: &str = "_eu/eu_spydrone/fx_spydrone";
pub const DRONE_HIT: &str = "weapons/impact/dirt/fx_mg_dirthit_m";

/// The bombing run effect of a power aircraft, by its art.
pub fn bombing_effect(art: Option<&str>) -> String {
    let art = art.unwrap_or_default();
    let effect = if art.contains("spysortie") {
        "_apa/apa_spysorties/fx_apa_spysorties"
    } else if art.contains("sortie") {
        "_apa/au_sortie/fx_au_sortie"
    } else if art.contains("/_eur/") {
        "_eu/eu_airbomber/fx_eu_airbomber_bombing"
    } else {
        "_apa/au_airbomber/fx_carpetbombing"
    };
    format!("{VFX}{effect}")
}

/// Speed of aircraft on power runs, m/s.
const AIRCRAFT_SPEED: Num = Num::int(90);
const AIRCRAFT_HEIGHT: Num = Num::int(25);
const DRONE_HEIGHT: Num = Num::int(18);
/// Drones circle at this many radians a second, this far out of their radius.
const DRONE_TURN_RATE: Num = Num::ratio(3, 5);
const DRONE_ORBIT: Num = Num::ratio(3, 5);
/// Shells start at least this high above their target, and fly at least this fast (m/s).
const SHELL_MIN_HEIGHT: Num = Num::int(30);
const SHELL_MIN_SPEED: Num = Num::int(40);
/// A shell bursts this close above the ground.
const SHELL_BURST_HEIGHT: Num = Num::HALF;
/// Seconds between a carpet bomber's bombs, and between an area's applications of its effects.
const BOMB_EVERY: Num = Num::ratio(1, 4);
const AREA_EVERY: Num = Num::HALF;

/// A shell of a staggered salvo that hasn't launched yet: not to be seen.
#[derive(Component)]
pub struct Waiting;

/// A launched power waiting out its activation delay.
#[derive(Component)]
#[require(crate::command::SimId)]
struct Pending {
    launch: Launch,
    /// Ticks left, this one included.
    ticks: u64,
}

/// A projectile falling onto its target point.
#[derive(Component)]
#[require(crate::command::SimId)]
struct Falling {
    target: Vec3n,
    velocity: Vec3n,
    damage: Num,
    splash: Num,
    effects: Vec<Timed>,
    team: PlayerId,
    /// Ticks until it launches (staggered salvos).
    wait: u64,
    /// Effect blueprints: the trail it leaves and the one it detonates with.
    trail: Option<String>,
    detonation: Option<String>,
}

/// An aircraft crossing the target, dropping its bombs as it passes overhead.
#[derive(Component)]
#[require(crate::command::SimId)]
struct Aircraft {
    velocity: Vec3n,
    target: Vec3n,
    /// Bombs left (carpet bombing walks its bombs along the path) and ticks to the next.
    bombs: u32,
    next_bomb: u64,
    damage: Num,
    bands: Vec<DamageBand>,
    radius: Num,
    team: PlayerId,
    /// Ticks until it leaves.
    life: u64,
    bombing: String,
}

/// A lingering area applying status effects every half second.
#[derive(Component)]
#[require(crate::command::SimId)]
pub struct Area {
    team: PlayerId,
    pub affects: Affects,
    pub radius: Num,
    /// Ticks until it ends, and until it next applies its effects.
    remaining: u64,
    effects: Vec<Timed>,
    next: u64,
}

/// A drone circling the target: reveals it and optionally shoots.
#[derive(Component)]
#[require(crate::command::SimId)]
struct Drone {
    center: Vec3n,
    radius: Num,
    /// Ticks until it leaves.
    remaining: u64,
    dps: Num,
    team: PlayerId,
    angle: Angle,
}

pub fn plugin(app: &mut App) {
    app.add_systems(FixedUpdate, (receive, pending, falling, aircraft, areas, drones).chain().in_set(Step::Combat));
}

/// A launched power waits out its delay.
fn receive(mut commands: Commands, mut launches: MessageReader<Launch>) {
    for launch in launches.read() {
        commands.spawn(Pending { launch: launch.clone(), ticks: ticks(launch.delay) });
    }
}

/// What a shot's projectile blueprint says it looks like.
pub fn projectile_visual(resolver: &mut Option<Resolver>, shot: &Shot) -> ProjectileVisual {
    shot.blueprint.as_deref().and_then(|b| resolver.as_mut()?.projectile_blueprint(b)).unwrap_or_default()
}

/// The strike's own detonation, else a generic explosion sized to the blast.
fn explode(effects: &mut MessageWriter<SpawnEffect>, detonation: Option<&str>, at: Vec3n, radius: Num) {
    let request = match detonation {
        Some(name) => SpawnEffect::at(name, at),
        None => SpawnEffect::at(format!("{VFX}{FALLBACK_DETONATION}"), at).scaled((radius / Num::int(8)).clamp(Num::ONE, Num::int(4))),
    };
    effects.write(request);
}

/// Damage fraction at `frac` of the radius, by cumulative bands (e.g. full in the inner 75 %).
fn band_fraction(bands: &[DamageBand], frac: Num) -> Num {
    if bands.is_empty() {
        return Num::ONE - Num::HALF * frac.clamp(Num::ZERO, Num::ONE);
    }
    let mut reach = Num::ZERO;
    for band in bands {
        reach += band.range;
        if frac <= reach + Num::ratio(1, 1000) {
            return band.damage;
        }
    }
    Num::ZERO
}

/// Damages `team`'s enemies around `at`, scaled by distance bands and the victims' armour status.
fn damage_area<F: bevy::ecs::query::QueryFilter>(
    units: &mut Query<(Entity, &Pose, &PlayerId, &Unit, &mut Health, Option<&mut Status>), F>,
    at: Vec3n,
    radius: Num,
    damage: Num,
    bands: &[DamageBand],
    team: PlayerId,
    players: &Players,
) {
    for (_, tf, other, unit, mut health, status) in units.iter_mut() {
        if !players.hostile(team, *other) {
            continue;
        }
        let d = tf.pos.xz().distance(at.xz()) - unit.radius;
        if d > radius {
            continue;
        }
        let frac = if radius > Num::ZERO { (d / radius).max(Num::ZERO) } else { Num::ZERO };
        health.take(damage.saturating_mul(band_fraction(bands, frac)).saturating_mul(armor_mult(status.as_deref())));
    }
}

/// Applies status effects to the affected side within `radius`.
#[allow(clippy::too_many_arguments)]
fn apply_status<F: bevy::ecs::query::QueryFilter>(
    commands: &mut Commands,
    units: &mut Query<(Entity, &Pose, &PlayerId, &Unit, &mut Health, Option<&mut Status>), F>,
    at: Vec3n,
    radius: Num,
    effects: &[Timed],
    team: PlayerId,
    affects: Affects,
    players: &Players,
) {
    if effects.is_empty() {
        return;
    }
    for (e, tf, other, unit, _, status) in units.iter_mut() {
        let wanted = match affects {
            Affects::Allies => players.allied(team, *other),
            Affects::Enemies => players.hostile(team, *other),
        };
        if !wanted || tf.pos.xz().distance(at.xz()) > radius + unit.radius {
            continue;
        }
        match status {
            Some(mut s) => effects.iter().for_each(|(eff, dur)| s.apply(*eff, *dur)),
            None => {
                let mut s = Status::default();
                effects.iter().for_each(|(eff, dur)| s.apply(*eff, *dur));
                commands.entity(e).insert(s);
            }
        }
    }
}

/// Where a shell aimed at `target` starts (its offset, at least [`SHELL_MIN_HEIGHT`] up) and its
/// velocity straight at the target.
fn shell_flight(target: Vec3n, shot: &Shot) -> (Vec3n, Vec3n) {
    let start = target + shot.offset.with_y(shot.offset.y.max(SHELL_MIN_HEIGHT));
    let velocity = (target - start).normalize_or(-Vec3n::Y) * shot.speed.max(SHELL_MIN_SPEED);
    (start, velocity)
}

/// A shell's position a tick later, and whether it has landed: down to burst height over the
/// ground, or at (within a millimetre, as `DT` is rounded down) or past its target.
fn fall(pos: Vec3n, velocity: Vec3n, target: Vec3n, ground: Num) -> (Vec3n, bool) {
    let pos = pos + velocity * DT;
    let at_target = (target - pos).dot(velocity) <= velocity.length() * Num::ratio(1, 1000);
    (pos, pos.y <= ground + SHELL_BURST_HEIGHT || at_target)
}

/// A drone `angle` round its orbit: its offset from the centre and the yaw along its path.
fn orbit(radius: Num, angle: Angle) -> (Vec2n, Angle) {
    let (sin, cos) = angle.sin_cos();
    (Vec2n::new(cos, sin) * (radius * DRONE_ORBIT), yaw_facing(Vec2n::new(-sin, cos)))
}

/// Falling projectiles for a salvo; with no shot data, one shell drops straight down.
#[allow(clippy::too_many_arguments)]
fn spawn_salvo(
    commands: &mut Commands,
    resolver: &mut Option<Resolver>,
    data: &GameData,
    shots: &[Shot],
    at: Vec3n,
    damage: Num,
    radius: Num,
    effects: &[Timed],
    team: PlayerId,
) {
    let default = [Shot::default()];
    let shots: &[Shot] = if shots.is_empty() { &default } else { shots };
    let count = Num::from_int(shots.len() as i64);
    for (i, shot) in shots.iter().enumerate() {
        // Salvos spread over the target area; a single shot lands on the point.
        let spread = if shots.len() > 1 {
            let (sin, cos) = (Num::from_int(i as i64) / count * Num::TAU).sin_cos();
            Vec2n::new(cos, sin) * (radius * Num::HALF)
        } else {
            Vec2n::ZERO
        };
        let target = data.ground_n(at.xz() + spread);
        let (start, velocity) = shell_flight(target, shot);
        let splash = if shot.splash > Num::ZERO { shot.splash.max(radius / count) } else { radius };
        let visual = projectile_visual(resolver, shot);
        let wait = ticks(shot.delay);
        let mut root = commands.spawn((
            crate::effects::facing(velocity).pose_at(start),
            Falling {
                target,
                velocity,
                damage: damage / count,
                splash,
                effects: effects.to_vec(),
                team,
                wait,
                trail: visual.trail.clone(),
                detonation: visual.detonation.clone(),
            },
        ));
        // Staggered shells appear when they launch.
        if wait > 0 {
            root.insert(Waiting);
        }
        let art = visual.mesh.clone().or_else(|| shot.art.clone());
        debug!("salvo shot {:?} from {:.0?}: trail {:?}, detonation {:?}", art, start.to_vec3(), visual.trail, visual.detonation);
        if let Some(key) = art {
            root.insert(Look { key, team });
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn pending(
    players: Res<Players>,
    mut commands: Commands,
    data: Res<GameData>,
    names: Option<Res<AssetNames>>,
    mut fx: MessageWriter<SpawnEffect>,
    mut models: ResMut<Models>,
    mut ids: ResMut<SimIds>,
    mut nav: ResMut<Nav>,
    mut queue: Query<(Entity, &SimId, &mut Pending)>,
    mut units: Query<(Entity, &Pose, &PlayerId, &Unit, &mut Health, Option<&mut Status>)>,
) {
    let mut resolver = names.as_ref().and_then(|n| n.0.as_ref()).map(|i| Resolver::new(&data.archive, i));
    for (e, _, mut p) in queue.iter_mut().sort::<&SimId>() {
        p.ticks = p.ticks.saturating_sub(1);
        if p.ticks > 0 {
            continue;
        }
        commands.entity(e).despawn();
        let (at, team) = (data.ground_n(p.launch.at.xz()), p.launch.team);
        debug!("power arrives at {:.0?}: {:?}", at.to_vec3(), std::mem::discriminant(&p.launch.behaviour));
        match &p.launch.behaviour {
            Behaviour::Bombard { shots, damage, radius, effects } => {
                spawn_salvo(&mut commands, &mut resolver, &data, shots, at, *damage, *radius, effects, team);
            }
            Behaviour::Superweapon { shots, damage, radius, dot, dot_duration, sub_radius, sub_damage } => {
                spawn_salvo(&mut commands, &mut resolver, &data, shots, at, *damage, *radius, &[], team);
                // Orbital collider: secondary strikes around the main one, with the main shell's look.
                let lead = &shots[..shots.len().min(1)];
                if *sub_radius > Num::ZERO && *sub_damage > Num::ZERO {
                    for k in 0..4 {
                        let (sin, cos) = (Num::int(k) * Num::FRAC_PI_2 + Num::ratio(2, 5)).sin_cos();
                        let sub = at + Vec3n::new(cos, Num::ZERO, sin) * (*radius * Num::ratio(3, 5));
                        spawn_salvo(&mut commands, &mut resolver, &data, lead, sub, *sub_damage, *sub_radius, &[], team);
                    }
                }
                if *dot > Num::ZERO && *dot_duration > Num::ZERO {
                    commands.spawn((
                        area_visual(at),
                        Area {
                            team,
                            affects: Affects::Enemies,
                            radius: *radius,
                            remaining: ticks(*dot_duration),
                            effects: vec![(StatusEffect::Burn(*dot), Num::ONE)],
                            next: 0,
                        },
                    ));
                }
            }
            Behaviour::AirRaid { aircraft: art, count, damage, bands, radius, time_to_target, line } => {
                // Aircraft come in from the far side of the map centre, in a loose V.
                let dir = -(-at.xz()).normalize_or(Vec2n::Y).extend_xz(Num::ZERO);
                let side = dir.cross(Vec3n::Y);
                let travel = AIRCRAFT_SPEED * *time_to_target;
                let middle = Num::from_int(i64::from(*count) - 1) / Num::TWO;
                for i in 0..*count {
                    let rank = Num::from_int(i64::from(i)) - middle;
                    let offset = if *line {
                        -dir * (rank.abs() * Num::int(25))
                    } else {
                        side * (rank * (*radius * Num::ratio(3, 5))) - dir * (rank.abs() * Num::int(15))
                    };
                    let target = at + offset;
                    let start = target - dir * travel + Vec3n::Y * AIRCRAFT_HEIGHT;
                    let bombs = if *line { 4 } else { 1 };
                    let mut aircraft = commands.spawn((
                        Pose::at(start).with_yaw(yaw_facing(dir.xz())),
                        Aircraft {
                            velocity: dir * AIRCRAFT_SPEED,
                            target,
                            bombs,
                            next_bomb: 0,
                            damage: *damage / Num::from_int(i64::from(bombs)),
                            bands: bands.clone(),
                            radius: *radius,
                            team,
                            life: ticks(*time_to_target * Num::ratio(5, 2) + Num::int(4)),
                            bombing: bombing_effect(art.as_deref()),
                        },
                    ));
                    match art {
                        Some(key) => {
                            aircraft.insert(Look { key: key.clone(), team });
                        }
                        None => warn!("power aircraft without a model"),
                    }
                }
            }
            Behaviour::Area { affects, radius, persistence, effects, damage } => {
                if *damage > Num::ZERO {
                    damage_area(&mut units, at, *radius, *damage, &[], team, &players);
                    explode(&mut fx, None, at, *radius * Num::ratio(3, 5));
                }
                apply_status(&mut commands, &mut units, at, *radius, effects, team, *affects, &players);
                commands.spawn((
                    area_visual(at),
                    Area {
                        team,
                        affects: *affects,
                        radius: *radius,
                        remaining: ticks(*persistence),
                        effects: effects.clone(),
                        next: ticks(AREA_EVERY),
                    },
                ));
            }
            Behaviour::Drone { art, radius, duration, dps } => {
                let above = at + Vec3n::Y * DRONE_HEIGHT;
                let mut drone = commands.spawn((
                    Pose::at(above),
                    Drone { center: at, radius: *radius, remaining: ticks(*duration), dps: *dps, team, angle: Angle::ZERO },
                    Reveal { team, radius: *radius * Num::TWO },
                ));
                if let Some(key) = art {
                    drone.insert(Look { key: key.clone(), team });
                }
                let entity = drone.id();
                fx.write(SpawnEffect::at(format!("{VFX}{DRONE_EFFECT}"), above).following(entity));
            }
            Behaviour::Deploy { units: kinds } => {
                let mut slot = 0i64;
                for (base, count) in kinds {
                    let Some(def) = data.catalog.units.values().find(|u| u.id.rsplit('/').next() == Some(base.as_str())) else {
                        warn!("deploy: no unit {base}");
                        continue;
                    };
                    for _ in 0..*count {
                        // Squads drop their members; anything else drops as itself.
                        let members: Vec<_> = if def.kind == UnitKind::Squad {
                            def.squad.iter().filter_map(|m| data.catalog.unit(&m.unit).map(|d| (d, Vec3n::from_vec3(m.offset)))).collect()
                        } else {
                            vec![(def, Vec3n::ZERO)]
                        };
                        let slot_n = Num::from_int(slot);
                        let (sin, cos) = (slot_n * Num::ratio(12, 5)).sin_cos();
                        let center = at.xz() + Vec2n::new(cos, sin) * (Num::int(8) + slot_n * Num::int(4));
                        slot += 1;
                        for (member, offset) in members {
                            let pose = Pose::at(data.ground_n(center + offset.xz()));
                            spawn_unit(&mut commands, &data, &mut nav, &mut models, &mut ids, member, team, pose);
                        }
                        fx.write(SpawnEffect::at(format!("{VFX}{DEPLOY_EFFECT}"), data.ground_n(center)));
                    }
                }
            }
        }
    }
}

/// Areas are drawn as rings by the view; the entity only needs a position.
fn area_visual(at: Vec3n) -> impl Bundle {
    Pose::at(at)
}

#[allow(clippy::too_many_arguments)]
fn falling(
    players: Res<Players>,
    mut commands: Commands,
    data: Res<GameData>,
    mut fx: MessageWriter<SpawnEffect>,
    mut shells: Query<(Entity, &SimId, &mut Pose, &mut Falling, Has<Waiting>), Without<Unit>>,
    mut units: Query<(Entity, &Pose, &PlayerId, &Unit, &mut Health, Option<&mut Status>), Without<Falling>>,
) {
    for (e, _, mut tf, mut shot, waiting) in shells.iter_mut().sort::<&SimId>() {
        if shot.wait > 0 {
            shot.wait -= 1;
            continue;
        }
        if waiting {
            commands.entity(e).remove::<Waiting>();
        }
        if let Some(trail) = shot.trail.take() {
            fx.write(SpawnEffect::at(trail, tf.pos).following(e));
        }
        let ground = data.ground_n(tf.pos.xz()).y;
        let (pos, landed) = fall(tf.pos, shot.velocity, shot.target, ground);
        tf.pos = pos;
        if !landed {
            continue;
        }
        let at = shot.target;
        debug!("power shot lands at {:.0?}, splash {}, damage {}", at.to_vec3(), shot.splash, shot.damage);
        commands.entity(e).despawn();
        explode(&mut fx, shot.detonation.as_deref(), at, shot.splash);
        damage_area(&mut units, at, shot.splash, shot.damage, &[], shot.team, &players);
        apply_status(&mut commands, &mut units, at, shot.splash, &shot.effects, shot.team, Affects::Enemies, &players);
    }
}

#[allow(clippy::too_many_arguments)]
fn aircraft(
    players: Res<Players>,
    mut commands: Commands,
    data: Res<GameData>,
    mut fx: MessageWriter<SpawnEffect>,
    mut planes: Query<(Entity, &SimId, &mut Pose, &mut Aircraft), Without<Unit>>,
    mut units: Query<(Entity, &Pose, &PlayerId, &Unit, &mut Health, Option<&mut Status>), Without<Aircraft>>,
) {
    for (e, _, mut tf, mut plane) in planes.iter_mut().sort::<&SimId>() {
        tf.pos += plane.velocity * DT;
        plane.life = plane.life.saturating_sub(1);
        if plane.life == 0 {
            commands.entity(e).despawn();
            continue;
        }
        // Bombs fall when the aircraft is over the target (and every `BOMB_EVERY` after, for carpets).
        let over = (tf.pos - plane.target).xz().dot(plane.velocity.xz()) >= Num::ZERO;
        if plane.bombs == 0 || !over {
            continue;
        }
        plane.next_bomb = plane.next_bomb.saturating_sub(1);
        if plane.next_bomb > 0 {
            continue;
        }
        plane.next_bomb = ticks(BOMB_EVERY);
        plane.bombs -= 1;
        let at = data.ground_n(tf.pos.xz());
        debug!("bomb drops at {:.0?}", at.to_vec3());
        fx.write(SpawnEffect::at(plane.bombing.clone(), at).toward(plane.velocity.with_y(Num::ZERO)));
        damage_area(&mut units, at, plane.radius, plane.damage, &plane.bands, plane.team, &players);
    }
}

fn areas(
    players: Res<Players>,
    mut commands: Commands,
    mut fields: Query<(Entity, &SimId, &Pose, &mut Area), Without<Unit>>,
    mut units: Query<(Entity, &Pose, &PlayerId, &Unit, &mut Health, Option<&mut Status>), Without<Area>>,
) {
    for (e, _, tf, mut area) in fields.iter_mut().sort::<&SimId>() {
        area.remaining = area.remaining.saturating_sub(1);
        if area.remaining == 0 {
            commands.entity(e).despawn();
            continue;
        }
        area.next = area.next.saturating_sub(1);
        if area.next > 0 {
            continue;
        }
        area.next = ticks(AREA_EVERY);
        apply_status(&mut commands, &mut units, tf.pos, area.radius, &area.effects, area.team, area.affects, &players);
    }
}

fn drones(
    players: Res<Players>,
    mut commands: Commands,
    data: Res<GameData>,
    mut fx: MessageWriter<SpawnEffect>,
    mut fliers: Query<(Entity, &SimId, &mut Pose, &mut Drone), Without<Unit>>,
    mut units: Query<(Entity, &Pose, &PlayerId, &Unit, &mut Health, Option<&mut Status>, &SimId), Without<Drone>>,
) {
    for (e, _, mut tf, mut drone) in fliers.iter_mut().sort::<&SimId>() {
        drone.remaining = drone.remaining.saturating_sub(1);
        if drone.remaining == 0 {
            commands.entity(e).despawn();
            continue;
        }
        drone.angle = drone.angle.turned(DRONE_TURN_RATE * DT);
        let (offset, yaw) = orbit(drone.radius, drone.angle);
        let p = data.ground_n(drone.center.xz() + offset) + Vec3n::Y * DRONE_HEIGHT;
        *tf = Pose::at(p).with_yaw(yaw);
        if drone.dps <= Num::ZERO {
            continue;
        }
        // Armed drones hit the nearest enemy under them.
        let team = drone.team;
        let target = units
            .iter_mut()
            .filter(|(_, t, other, ..)| players.hostile(team, **other) && t.pos.xz().distance(drone.center.xz()) <= drone.radius)
            .min_by(|a, b| a.1.pos.distance(p).cmp(&b.1.pos.distance(p)).then(a.6.cmp(b.6)));
        if let Some((_, t, _, _, mut health, status, _)) = target {
            health.take((drone.dps * DT).saturating_mul(armor_mult(status.as_deref())));
            // A burst shows every half second.
            if drone.remaining.is_multiple_of(ticks(Num::HALF)) {
                fx.write(SpawnEffect::at(format!("{VFX}{DRONE_HIT}"), t.pos));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(x: i32, y: i32, z: i32) -> Vec3n {
        Vec3n::new(Num::int(x), Num::int(y), Num::int(z))
    }

    fn landing_tick(shot: &Shot, target: Vec3n, ground: Num) -> u64 {
        let (mut pos, velocity) = shell_flight(target, shot);
        (1..1000)
            .find(|_| {
                let (next, landed) = fall(pos, velocity, target, ground);
                pos = next;
                landed
            })
            .expect("lands")
    }

    #[test]
    fn a_shell_lands_after_its_flight_at_its_speed() {
        // 30 m up and 40 m across: 50 m at 50 m/s is one second.
        let shot = Shot { offset: v(40, 30, 0), speed: Num::int(50), ..Shot::default() };
        assert_eq!(landing_tick(&shot, v(0, 0, 0), Num::ZERO), 30);
        // Over a dip it still bursts at its target.
        assert_eq!(landing_tick(&shot, v(0, 0, 0), Num::int(-10)), 30);
        // Lower than 30 m up starts at 30 m; slower than 40 m/s flies at 40: 30 m straight down
        // bursting half a metre up is 29.5 m, 22.125 ticks.
        let dropped = Shot { offset: v(0, 10, 0), speed: Num::int(5), ..Shot::default() };
        assert_eq!(landing_tick(&dropped, v(0, 0, 0), Num::ZERO), 23);
        // Over ground 6 m above the target it bursts 6.5 m up: 23.5 m, 17.625 ticks.
        assert_eq!(landing_tick(&dropped, v(0, 0, 0), Num::int(6)), 18);
    }

    #[test]
    fn a_drone_flies_along_its_orbit() {
        let radius = Num::int(50);
        for step in [0, 10, 40, 100] {
            let angle = Angle::ZERO.turned(DRONE_TURN_RATE * DT * Num::int(step));
            let (here, yaw) = orbit(radius, angle);
            assert_eq!(here.length().round_int(), 30, "60 % of its radius out");
            let (next, _) = orbit(radius, angle.turned(DRONE_TURN_RATE * DT));
            let heading = (next - here).normalize_or_zero();
            let facing = Pose::at(Vec3n::ZERO).with_yaw(yaw).forward_xz();
            assert!(heading.dot(facing) > Num::ratio(999, 1000), "step {step}: faces {facing:?}, flies {heading:?}");
        }
    }

    #[test]
    fn bands_deal_their_damage_out_to_their_reach() {
        let bands = [DamageBand { damage: Num::ONE, range: Num::ratio(3, 4) }, DamageBand { damage: Num::HALF, range: Num::ratio(1, 4) }];
        assert_eq!(band_fraction(&bands, Num::ratio(1, 2)), Num::ONE);
        assert_eq!(band_fraction(&bands, Num::ratio(9, 10)), Num::HALF);
        assert_eq!(band_fraction(&bands, Num::ratio(11, 10)), Num::ZERO);
        // Without bands, damage falls off to half at the edge.
        assert_eq!(band_fraction(&[], Num::ONE), Num::HALF);
    }
}

//! Target acquisition, weapon fire, projectiles and death, using the blueprints' weapon data.

use bevy::prelude::*;

use crate::num::{Angle, Num, Vec3n, n};
use crate::pose::{Basis, Pose, rotate_y};

use super::ammo::Ammo;
use super::animation::{Ant, ClipTimes, Died, Dying, Fired, Hit, death_ticks, kill};
use super::effects::facing;
use super::fog::FogOwner;
use super::garrison::Garrisoned;
use super::models::{Look, Models};
use super::movement::Turret;
use super::players::{Experience, Players};
use super::power::Unpowered;
use super::sound::{Sfx, SfxKind, Voice, VoiceLine};
use super::status::{Status, armor_mult, can_attack, cloaked, damage_mult, sight_cap};
use super::units::{Armored, AttackTarget, FireArc, Flying, ForcedTarget, Health, HoldFire, PlayerId, RangeBonus, Unit, WeaponSlot, Weapons};
use super::veterancy::{Killed, LastAttacker};
use super::weapon_fx::{Launch, ProjectileImpact, WeaponFired, WeaponFx, miss_radius};
use super::{DT, GameData, SimId, SimRng, SimTick, Step};
use crate::blueprint::Armor;

/// A shot in flight. It homes on its target along `ground` (the straight path); lobbed shells
/// ride an arc above it. What it looks like is up to [`weapon_fx`](super::weapon_fx).
#[derive(Component)]
#[require(crate::command::SimId)]
struct Projectile {
    /// Who fired it, credited with the kill.
    source: Entity,
    target: Entity,
    damage: Num,
    speed: Num,
    unit: String,
    weapon: String,
    launch: Launch,
    /// Where a missed shot lands, relative to the target's centre.
    miss: Option<Vec3n>,
    ground: Vec3n,
    travelled: Num,
    /// Peak height of the arc over the straight path, m.
    arc: Num,
}

/// A unit's weapon volleys: how many it has started, and the projectiles still to leave (a volley
/// fires every barrel, each shot after its spawn delay and its repeats spaced out).
#[derive(Component, Default)]
pub struct Volleys {
    pub fired: u32,
    pending: Vec<PendingShot>,
}

struct PendingShot {
    left: Num,
    target: Entity,
    damage: Num,
    weapon: String,
    /// Speed when the data names none for the shot.
    speed: Num,
    /// Seconds from launch to damage for direct-damage weapons (0 otherwise).
    damage_delay: Num,
    launch: Launch,
}

/// The visible part of a slow beam shot (a laser's projectile crawls along at a few m/s while its
/// beam reaches the target): it flies straight for its time to live while the damage lands after
/// the weapon's damage delay.
#[derive(Component)]
#[require(crate::command::SimId)]
struct Beam {
    velocity: Vec3n,
    left: Num,
}

pub fn plugin(app: &mut App) {
    app.init_resource::<Experience>().add_systems(
        FixedUpdate,
        (acquire_targets, fire_weapons, launch_shots, update_projectiles, fly_beams, cleanup_dead).chain().in_set(Step::Combat),
    );
}

/// Distance between footprints, so large targets are hit at their edge.
fn gap(a: Vec3n, b: Vec3n, radius: Num) -> Num {
    a.xz().distance(b.xz()) - radius
}

/// Damage of one hit: the weapon's damage raised by its `BonusDamage` percentages for the damage
/// types the target is vulnerable to (the guess of `blueprint::estimate_damage`).
fn hit_damage(slot: &WeaponSlot, target: &Armor) -> Num {
    let bonus: i64 = slot.def.bonuses.iter().filter(|b| target.vulnerabilities.contains(&b.damage_type)).map(|b| b.bonus_percent).sum();
    slot.stats.damage.mul_div(Num::from_int(100 + bonus), Num::int(100))
}

/// Seconds to fly `distance` at `speed` (a crawl of at least 1 cm/s).
fn flight_time(distance: Num, speed: Num) -> Num {
    distance / speed.max(Num::ratio(1, 100))
}

/// How high a shell falling at `drop` m/s² rises over the straight line when it flies `distance`
/// at `speed`: launched to come back down after T, it peaks g·T²/8 above it (at most 80 m).
fn arc_height(drop: Num, distance: Num, speed: Num) -> Num {
    // Past a minute's flight the peak is at the cap anyway; this keeps T² in range.
    let flight = flight_time(distance, speed).min(Num::int(60));
    (drop * flight * flight / Num::int(8)).min(Num::int(80))
}

/// Height over the straight line a fraction `f` of the way along an arc peaking at `arc`: the
/// parabola through both ends.
fn arc_lift(arc: Num, f: Num) -> Num {
    Num::int(4) * arc * f * (Num::ONE - f)
}

type Shooter<'a> = (
    Entity,
    &'a SimId,
    &'a Pose,
    &'a PlayerId,
    &'a Weapons,
    &'a mut AttackTarget,
    Option<&'a Status>,
    Option<&'a RangeBonus>,
    Has<HoldFire>,
    Has<ForcedTarget>,
    Has<Unpowered>,
);

/// Keeps a valid in-range target, otherwise picks the nearest enemy in range. Garrisoned units
/// are hidden inside their structure and can't be targeted.
fn acquire_targets(
    mut shooters: Query<Shooter>,
    targets: Query<(Entity, &Pose, &PlayerId, &Unit, Option<&Status>, Has<Flying>, &SimId), Without<Garrisoned>>,
    mut voice: MessageWriter<Voice>,
    fog: Option<Res<super::fog::Fog>>,
    players: Res<Players>,
) {
    for (me, _, tf, team, weapons, mut atk, status, bonus, hold, forced, unpowered) in shooters.iter_mut().sort::<&SimId>() {
        let bonus = bonus.map_or(Num::ZERO, |b| b.0);
        // Disabled, attack-locked or unpowered units drop their target; blinded ones see only so far.
        let range = sight_cap(status).map_or(weapons.max_range() + bonus, |cap| cap.min(weapons.max_range() + bonus));
        if range <= Num::ZERO || !can_attack(status) || hold || unpowered {
            atk.0 = None;
            continue;
        }
        // An ordered target stays until it is gone.
        if forced && atk.0.is_some_and(|e| targets.contains(e)) {
            continue;
        }
        // Units only engage visible, uncloaked enemies.
        // Only weapons that can engage the target's domain (air or ground) count.
        let in_range = |(_, t, other, u, s, air, _): &(Entity, &Pose, &PlayerId, &Unit, Option<&Status>, bool, &SimId)| {
            players.hostile(*team, **other)
                && !cloaked(*s)
                && gap(tf.pos, t.pos, u.radius) <= range.min(weapons.range_against(*air) + bonus)
                && fog.as_ref().is_none_or(|f| f.visible(*team, t.pos.xz()))
        };
        if atk.0.and_then(|e| targets.get(e).ok()).is_some_and(|t| in_range(&t)) {
            continue;
        }
        let previous = atk.0;
        // The nearest; between equally near ones, the first spawned.
        atk.0 = targets
            .iter()
            .filter(in_range)
            .min_by(|a, b| a.1.pos.distance(tf.pos).cmp(&b.1.pos.distance(tf.pos)).then(a.6.cmp(b.6)))
            .map(|(e, ..)| e);
        if previous.is_none() && atk.0.is_some() {
            voice.write(Voice { unit: me, line: VoiceLine::Attack });
        }
    }
}

type FiringUnit<'a> = (
    Entity,
    &'a SimId,
    &'a Pose,
    &'a Unit,
    &'a mut Weapons,
    &'a mut Volleys,
    &'a AttackTarget,
    Option<&'a Status>,
    Option<&'a FireArc>,
    Option<&'a RangeBonus>,
    Option<&'a mut Ammo>,
    Has<HoldFire>,
);

/// Starts volleys: each weapon off cooldown with its target in range queues its projectiles.
#[allow(clippy::too_many_arguments)]
fn fire_weapons(
    fx: Res<WeaponFx>,
    mut shooters: Query<FiringUnit>,
    targets: Query<(&Pose, &Unit, &Armored, Has<Flying>)>,
    mut sfx: MessageWriter<Sfx>,
    mut shots: MessageWriter<Fired>,
    mut rng: ResMut<SimRng>,
) {
    for (shooter, _, tf, unit, mut weapons, mut volleys, atk, status, arc, bonus, mut ammo, hold) in shooters.iter_mut().sort::<&SimId>() {
        let target = atk.0.filter(|_| can_attack(status) && !hold).and_then(|e| targets.get(e).ok().map(|t| (e, t)));
        let bonus = bonus.map_or(Num::ZERO, |b| b.0);
        let mut fired = false;
        for slot in &mut weapons.0 {
            slot.cooldown = (slot.cooldown - crate::DT).max(Num::ZERO);
            let Some((entity, (ttf, tunit, armor, air))) = target else { continue };
            if slot.cooldown > Num::ZERO || !slot.hits(air) || gap(tf.pos, ttf.pos, tunit.radius) > slot.stats.range + bonus {
                continue;
            }
            if arc.is_some_and(|a| !a.covers(tf.forward_xz(), (ttf.pos - tf.pos).xz())) {
                continue;
            }
            // Weapons on a magazine fire only while it has rounds.
            let magazine = ammo.as_deref_mut().filter(|a| a.feeds(&slot.def.name));
            if magazine.as_ref().is_some_and(|a| !a.can_fire()) {
                continue;
            }
            if let Some(magazine) = magazine {
                magazine.spend();
            }
            slot.cooldown = slot.stats.rate_of_fire.max(Num::ratio(1, 20));
            let launches = fx.volley(&unit.def, &slot.def.name, || rng.uniform_n());
            let launches = if launches.is_empty() { vec![Launch::default()] } else { launches };
            let damage = hit_damage(slot, &armor.0).mul_div(damage_mult(status), Num::from_int(launches.len() as i64));
            volleys.pending.extend(launches.into_iter().map(|launch| PendingShot {
                left: launch.delay,
                target: entity,
                damage,
                weapon: slot.def.name.clone(),
                speed: slot.stats.projectile_speed,
                damage_delay: slot.stats.damage_delay,
                launch,
            }));
            fired = true;
        }
        if fired {
            volleys.fired += 1;
            sfx.write(Sfx { unit: unit.def.clone(), kind: SfxKind::Fire, at: tf.pos });
            shots.write(Fired(shooter));
        }
    }
}

/// Sends off the projectiles whose time has come, from their barrel's muzzle, toward the target or
/// (for the share that misses) the ground near it.
#[allow(clippy::too_many_arguments)]
fn launch_shots(
    mut commands: Commands,
    fx: Res<WeaponFx>,
    data: Res<GameData>,
    models: Res<Models>,
    mut shooters: Query<(Entity, &SimId, &Pose, &Unit, &PlayerId, &mut Volleys, Option<&Look>, Option<&Turret>)>,
    targets: Query<(&Pose, &Unit)>,
    mut visuals: MessageWriter<WeaponFired>,
    mut rng: ResMut<SimRng>,
) {
    for (shooter, _, tf, unit, team, mut volleys, look, turret) in shooters.iter_mut().sort::<&SimId>() {
        if volleys.pending.is_empty() {
            continue;
        }
        let mut due = Vec::new();
        let mut i = 0;
        while i < volleys.pending.len() {
            volleys.pending[i].left -= DT;
            if volleys.pending[i].left <= Num::ZERO {
                due.push(volleys.pending.swap_remove(i));
            } else {
                i += 1;
            }
        }
        for p in due {
            // A target gone before its shot leaves is not shot at.
            let Ok((ttf, tunit)) = targets.get(p.target) else { continue };
            let launch = p.launch;
            let shot = fx.shot(&unit.def, &p.weapon, launch.barrel, launch.shot);
            let model = look.and_then(|l| models.peek(&l.key));
            let mount = fx
                .muzzle(&unit.def, &p.weapon, launch.barrel, tf, model, turret.map_or(Angle::ZERO, |t| t.yaw))
                .unwrap_or(tf.pos + Vec3n::Y * unit.height * Num::ratio(7, 10));
            let body = ttf.pos + Vec3n::Y * tunit.height * Num::HALF;
            let muzzle = mount + facing(body - mount).apply(shot.map_or(Vec3n::ZERO, |s| Vec3n::from_vec3(s.offset)));
            let distance = muzzle.distance(body);
            let miss = shot.filter(|s| s.hit_rate < 100 && rng.uniform_n() * Num::int(100) >= Num::from_int(s.hit_rate.into())).map(|s| {
                let radius = miss_radius(s, distance).max(tunit.radius + Num::ONE);
                let toward = rotate_y(Vec3n::X, Angle::wrap(rng.uniform_n() * Num::TAU));
                let reach = radius * (Num::HALF + Num::HALF * rng.uniform_n());
                data.ground_n((ttf.pos + toward * reach).xz()) - body
            });
            let aim = body + miss.unwrap_or(Vec3n::ZERO);
            let range = muzzle.distance(aim);
            let mut speed = shot.map(|s| n(s.speed)).filter(|s| *s > Num::ZERO).unwrap_or(p.speed);
            // A beam's projectile is too slow to carry the hit: it is shown on its own, and an
            // unseen shot lands the damage on time.
            let beam = p.damage_delay > Num::ZERO && flight_time(range, speed) > p.damage_delay * Num::TWO + Num::ratio(1, 5);
            let shown = beam.then(|| {
                let life = shot.and_then(|s| s.projectile.as_ref()).map_or(Num::ONE, |pr| n(pr.time_to_live)).clamp(Num::ratio(1, 5), Num::int(5));
                let velocity = (aim - muzzle).normalize_or_zero() * speed;
                commands.spawn((facing(velocity).pose_at(muzzle), FogOwner(*team), Beam { velocity, left: life })).id()
            });
            if beam {
                speed = range / p.damage_delay.max(Num::ratio(1, 1000));
            }
            let arc = arc_height(fx.drop(&unit.def, &p.weapon), range, speed);
            let forward = Basis::of(tf).apply(-Vec3n::Z);
            let dir = (aim - muzzle).normalize_or(forward) + Vec3n::Y * (Num::int(4) * arc / range.max(Num::ONE));
            let projectile = commands
                .spawn((
                    facing(dir).pose_at(muzzle),
                    FogOwner(*team),
                    Projectile {
                        source: shooter,
                        target: p.target,
                        damage: p.damage,
                        speed,
                        unit: unit.def.clone(),
                        weapon: p.weapon.clone(),
                        launch,
                        miss,
                        ground: muzzle,
                        travelled: Num::ZERO,
                        arc,
                    },
                ))
                .id();
            visuals.write(WeaponFired {
                unit: unit.def.clone(),
                weapon: p.weapon,
                launch,
                team: *team,
                mount,
                at: muzzle,
                dir: dir.normalize_or_zero(),
                projectile: shown.unwrap_or(projectile),
            });
        }
    }
}

fn update_projectiles(
    mut commands: Commands,
    mut shells: Query<(Entity, &SimId, &mut Pose, &mut Projectile), Without<Unit>>,
    mut targets: Query<(&Pose, &Unit, &mut Health, Option<&Status>, Option<&mut LastAttacker>)>,
    mut hits: MessageWriter<Hit>,
    mut impacts: MessageWriter<ProjectileImpact>,
) {
    for (e, _, mut tf, mut p) in shells.iter_mut().sort::<&SimId>() {
        let Ok((ttf, unit, mut hp, status, attacker)) = targets.get_mut(p.target) else {
            commands.entity(e).despawn();
            continue;
        };
        let aim = ttf.pos + Vec3n::Y * unit.height * Num::HALF + p.miss.unwrap_or(Vec3n::ZERO);
        let to = aim - p.ground;
        let left = to.length();
        let step = p.speed * DT;
        if left <= step {
            hp.take(p.damage.saturating_mul(armor_mult(status)));
            match attacker {
                Some(mut a) => a.0 = p.source,
                None => {
                    commands.entity(p.target).insert(LastAttacker(p.source));
                }
            }
            hits.write(Hit { target: p.target, from: p.ground - to.normalize_or_zero() * Num::int(10) });
            let target = if p.miss.is_some() { Entity::PLACEHOLDER } else { p.target };
            impacts.write(ProjectileImpact { unit: p.unit.clone(), weapon: p.weapon.clone(), launch: p.launch, at: aim, target });
            commands.entity(e).despawn();
        } else {
            p.ground += to.normalize_or_zero() * step;
            p.travelled += step;
            // Fraction of the way along the arc, from the distance flown and the distance left.
            let f = p.travelled / (p.travelled + left - step).max(Num::ratio(1, 1000));
            let at = p.ground + Vec3n::Y * arc_lift(p.arc, f);
            *tf = match (at - tf.pos).try_normalize() {
                Some(dir) => facing(dir).pose_at(at),
                None => Pose { pos: at, ..*tf },
            };
        }
    }
}

fn fly_beams(mut commands: Commands, mut beams: Query<(Entity, &SimId, &mut Pose, &mut Beam)>) {
    for (e, _, mut tf, mut beam) in beams.iter_mut().sort::<&SimId>() {
        tf.pos += beam.velocity * DT;
        beam.left -= DT;
        if beam.left <= Num::ZERO {
            commands.entity(e).despawn();
        }
    }
}

/// Destroyed units start dying, for as long as their death takes (see [`death_ticks`]). The
/// player that made the kill earns the unit's experience value, and so does whoever fired the
/// killing shot.
#[allow(clippy::too_many_arguments)]
fn cleanup_dead(
    mut commands: Commands,
    q: Query<(Entity, &SimId, &Health, &Unit, &Pose, &PlayerId, Option<&LastAttacker>, Has<super::units::Structure>), Without<Dying>>,
    owners: Query<&PlayerId>,
    players: Res<Players>,
    mut sfx: MessageWriter<Sfx>,
    data: Res<GameData>,
    ant: Res<Ant>,
    mut clips: ResMut<ClipTimes>,
    tick: Res<SimTick>,
    mut experience: ResMut<Experience>,
    mut killed: MessageWriter<Killed>,
    mut died: MessageWriter<Died>,
) {
    for (e, _, h, unit, tf, team, attacker, structure) in q.iter().sort::<&SimId>() {
        if h.hp > Num::ZERO {
            continue;
        }
        let def = data.catalog.unit(&unit.def);
        let worth = def.and_then(|d| d.experience_on_death).unwrap_or(1);
        let killer = players.killer(*team, attacker.and_then(|a| owners.get(a.0).ok()).copied());
        if let Some(k) = killer {
            experience.0[k.index()] += worth;
        }
        killed.write(Killed { victim: e, killer: attacker.map(|a| a.0), worth });
        sfx.write(Sfx { unit: unit.def.clone(), kind: SfxKind::Death, at: tf.pos });
        died.write(Died { entity: e, def: unit.def.clone(), pose: *tf, team: *team, structure, radius: unit.radius, height: unit.height });
        let until = tick.0 + death_ticks(&data, &ant, &mut clips, def, structure);
        kill(&mut commands, e, Dying { until, team: *team, killer });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::blueprint::{DamageBonus, WeaponDef};

    #[test]
    fn a_shell_arcs_as_high_as_gravity_lifts_it_over_its_flight() {
        // 120 m at 40 m/s is a 3 s flight. Falling at 10 m/s², a shell back on the line after 3 s
        // left it climbing at g·T/2 = 15 m/s and peaked v²/2g = 11.25 m up, at mid-flight.
        let (g, t) = (Num::int(10), Num::int(3));
        let climb = g * t / Num::TWO;
        let peak = climb * climb / (Num::TWO * g);
        let arc = arc_height(g, Num::int(120), Num::int(40));
        assert_eq!(arc, peak);
        assert_eq!(arc_lift(arc, Num::HALF), peak);
        // A quarter of the way, at T/4: v·t − g·t²/2.
        let quarter = t / Num::int(4);
        assert_eq!(arc_lift(arc, Num::ratio(1, 4)), climb * quarter - g * quarter * quarter / Num::TWO);
        assert_eq!(arc_lift(arc, Num::ZERO), Num::ZERO);
        assert_eq!(arc_lift(arc, Num::ONE), Num::ZERO);
        // Straight-flying shots don't arc; long lobs stop at 80 m.
        assert_eq!(arc_height(Num::ZERO, Num::int(120), Num::int(40)), Num::ZERO);
        assert_eq!(arc_height(Num::int(100), Num::int(400), Num::int(20)), Num::int(80));
    }

    fn rocket(damage: i64, bonus_percent: i64) -> WeaponSlot {
        WeaponSlot::new(&WeaponDef {
            name: "Rocket".into(),
            enabled: true,
            display_name_key: None,
            range: 40.0,
            min_range: 0.0,
            optimal_range: 1.0,
            damage,
            rate_of_fire: 2.0,
            first_shot_delay: 0.0,
            damage_delay: 0.0,
            bonuses: vec![DamageBonus { damage_type: "Armor".into(), bonus_percent }],
            target: "Ground".into(),
            direct_damage: false,
            drive_by: false,
            suicidal: false,
            projectile_speed: None,
            hit_rate: None,
            mount: None,
        })
    }

    #[test]
    fn a_new_weapon_waits_out_its_first_shot_delay() {
        // `FirstShotDelay` 0.75 s: the unit gets the weapon with that long to go before it fires.
        let mut def = rocket(85, 0).def;
        def.first_shot_delay = 0.75;
        let slot = WeaponSlot::new(&def);
        assert_eq!(slot.stats.first_shot_delay, Num::ratio(3, 4));
        assert_eq!(slot.cooldown, Num::ratio(3, 4));
        // Without one, it may fire at once.
        assert_eq!(rocket(85, 0).cooldown, Num::ZERO);
    }

    #[test]
    fn bonus_damage_applies_to_vulnerable_targets() {
        let tank = Armor { vulnerabilities: vec!["Armor".into()], ..default() };
        let infantry = Armor { vulnerabilities: vec!["Bullet".into()], ..default() };
        assert_eq!(hit_damage(&rocket(85, 50), &tank), Num::ratio(255, 2));
        assert_eq!(hit_damage(&rocket(85, 50), &infantry), Num::int(85));
        // Veterancy's damage counts, not the blueprint's.
        let mut veteran = rocket(85, 50);
        veteran.stats.damage = Num::int(100);
        assert_eq!(hit_damage(&veteran, &tank), Num::int(150));
    }

    #[test]
    fn huge_damage_with_a_bonus_saturates() {
        // Two billion and half again is past fixed point's range: held at the top, not wrapped.
        let tank = Armor { vulnerabilities: vec!["Armor".into()], ..default() };
        let damage = hit_damage(&rocket(2_000_000_000, 50), &tank);
        assert!(damage >= Num::int(2_000_000_000), "{damage:?}");
        #[cfg(not(feature = "float-sim"))]
        assert_eq!(damage, Num::MAX);
        // A unit with two billion health, hit for all of it, is dead; a dead one hit again stays dead.
        let mut health = Health { hp: Num::int(2_000_000_000), max: Num::int(2_000_000_000) };
        health.take(damage);
        assert!(health.hp <= Num::ZERO, "{:?}", health.hp);
        health.hp = -Num::ONE;
        health.take(Num::MAX);
        assert!(health.hp < Num::ZERO, "{:?}", health.hp);
    }
}

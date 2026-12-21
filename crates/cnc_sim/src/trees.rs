//! Destructible trees (`VegetationTreeEntityData`, see `vegetation`): they break as props do
//! (blasts, structures placed on them) or when a crushing vehicle drives into the stem. A broken
//! tree falls over about its base, away from what broke it and within the data's fall range, plays
//! the data's fall and ground-impact effects (the alpha's palms name none), lies for its
//! `PartsTimeToLive` and sinks away. Their swaying in the wind is the view's.

use bevy::prelude::*;

use super::effects::SpawnEffect;
use super::props::Prop;
use super::units::{Flying, Structure, Unit};
use super::{DT, SimId, Step};
use crate::lookup::LookupMap;
use crate::num::{Num, Vec2n, Vec3n, n};
use crate::pose::{Basis, Pose};
use crate::vegetation::VegetationTree;

/// A tree's fall ends with the stem this far from upright, radians: its crown props it up
/// short of lying flat.
const REST_TILT: Num = Num::ratio(145, 100);
/// Share of the fall's speed a tree bounces back with when it hits the ground.
const BOUNCE: Num = Num::ratio(15, 100);
/// Tilt a broken tree starts its fall with, radians, and its kick, rad/s.
const START_TILT: Num = Num::ratio(4, 100);
const START_KICK: Num = Num::ratio(1, 4);
/// How long a fallen tree takes to sink out of sight, s, and how far, m.
const SINK_TIME: Num = Num::int(3);
const SINK_DEPTH: Num = Num::int(3);

/// A destructible tree, as the level's data describes it.
#[derive(Component, Clone)]
pub struct TreeSpec(pub VegetationTree);

/// A broken tree on its way down, and then lying there.
#[derive(Component)]
pub struct Falling {
    /// World axis it tips over about (through its base).
    axis: Vec3n,
    upright: Basis,
    tilt: Num,
    rate: Num,
    /// Seconds since it came to rest.
    down: Option<Num>,
    time_to_live: Num,
    base: Vec3n,
    height: Num,
}

impl Falling {
    /// Still on its way down.
    pub fn falling(&self) -> bool {
        self.down.is_none()
    }
}

/// A falling rod pivoting on its base: tilt `theta` (radians from upright) and its rate after
/// `dt` seconds under gravity, for a tree `height` metres tall.
pub fn fall_step(theta: Num, omega: Num, height: Num, dt: Num) -> (Num, Num) {
    const G: Num = Num::ratio(981, 100);
    let alpha = Num::ratio(3, 2) * G / height.max(Num::HALF) * theta.sin();
    let omega = omega + alpha * dt;
    (theta + omega * dt, omega)
}

/// `x` brought into `0..m`.
fn rem_euclid(x: Num, m: Num) -> Num {
    let r = x % m;
    if r < Num::ZERO { r + m } else { r }
}

/// Unsigned difference of two headings, degrees.
fn degrees_between(a: Num, b: Num) -> Num {
    let d = rem_euclid(a - b, Num::int(360));
    d.min(Num::int(360) - d)
}

/// Direction (tree frame, Bevy XZ, unit) the tree falls in: away from what broke it (`away`), kept
/// within the data's `FallDirectionStart..End` (game headings, degrees: 0 at game +Z, Bevy -Z;
/// 90 at game +X, Bevy -X); with nothing to fall away from, the middle of that range.
pub fn fall_direction(tree: &VegetationTree, away: Option<Vec2n>) -> Vec2n {
    let full_turn = Num::int(360);
    let (start, end) = (n(tree.fall_direction.0), n(tree.fall_direction.1));
    let span = rem_euclid(end - start, full_turn);
    let full = (end - start).abs() >= full_turn;
    let heading = match away.filter(|a| a.length_squared() > Num::ratio(1, 1_000_000)) {
        Some(a) => {
            let wanted = rem_euclid((-a.x).atan2(-a.y) * Num::int(180) / Num::PI, full_turn);
            if full || rem_euclid(wanted - start, full_turn) <= span {
                wanted
            } else if degrees_between(wanted, start) <= degrees_between(wanted, end) {
                start
            } else {
                end
            }
        }
        None => start + span * Num::HALF,
    };
    let (s, c) = (heading * Num::PI / Num::int(180)).sin_cos();
    Vec2n::new(-s, -c)
}

pub fn plugin(app: &mut App) {
    app.add_systems(FixedUpdate, (contact, fell, fall).chain().in_set(Step::Late));
}

/// Crushing vehicles break the trees they drive into.
fn contact(
    data: Res<super::GameData>,
    units: Query<(Entity, &SimId, &Unit, &Pose), (Without<Structure>, Without<Flying>)>,
    mut trees: Query<(&SimId, &Pose, &mut Prop), With<TreeSpec>>,
    mut last: Local<LookupMap<Entity, Vec3n>>,
) {
    let mut seen = LookupMap::with_capacity(last.len());
    for (e, _, unit, tf) in units.iter().sort::<&SimId>() {
        let at = tf.pos;
        seen.insert(e, at);
        let Some(before) = last.get(&e) else { continue };
        let velocity = (at - *before).xz() / DT;
        let speed = velocity.length();
        let Some(crusher) = data.catalog.unit(&unit.def).and_then(|d| d.movement.as_ref()).map(|m| m.crusher.as_str()) else { continue };
        for (_, ttf, mut prop) in trees.iter_mut().sort::<&SimId>() {
            let reach = unit.radius + prop.half.x;
            if prop.hp > Num::ZERO && ttf.pos.xz().distance(at.xz()) <= reach && prop.broken_by(crusher, speed) {
                prop.hp = Num::ZERO;
                // It falls the way the vehicle was going.
                prop.hit_from = Some(ttf.pos - velocity.normalize_or_zero().extend_xz(Num::ZERO));
            }
        }
    }
    *last = seen;
}

/// Broken trees start falling.
fn fell(mut commands: Commands, trees: Query<(Entity, &SimId, &TreeSpec, &Pose, &Prop)>, mut effects: MessageWriter<SpawnEffect>) {
    for (e, _, TreeSpec(tree), tf, prop) in trees.iter().sort::<&SimId>() {
        if prop.hp > Num::ZERO {
            continue;
        }
        let upright = Basis::of(tf);
        let away = prop.hit_from.map(|from| upright.inverse().apply(tf.pos - from).xz());
        let direction = upright.apply(fall_direction(tree, away).extend_xz(Num::ZERO));
        let axis = Vec3n::Y.cross(direction).normalize_or(Vec3n::X);
        debug!("{} falls toward {direction:?}", prop.def.rsplit('/').next().unwrap_or(&prop.def));
        for name in [&tree.stem_rip_effect, &tree.tree_fall_effect].into_iter().flatten() {
            effects.write(SpawnEffect::at(name.clone(), tf.pos));
        }
        commands.entity(e).remove::<Prop>().insert(Falling {
            axis,
            upright,
            tilt: START_TILT,
            rate: START_KICK,
            down: None,
            time_to_live: n(tree.parts_time_to_live()),
            base: tf.pos,
            height: n(tree.height()),
        });
    }
}

/// Falling trees tip over about their base, hit the ground, lie there for their time to live
/// and sink away.
fn fall(mut commands: Commands, mut trees: Query<(Entity, &SimId, &TreeSpec, &mut Falling, &mut Pose)>, mut effects: MessageWriter<SpawnEffect>) {
    for (e, _, TreeSpec(tree), mut falling, mut tf) in trees.iter_mut().sort::<&SimId>() {
        match falling.down {
            None => {
                let (tilt, rate) = fall_step(falling.tilt, falling.rate, falling.height, DT);
                if tilt >= REST_TILT {
                    falling.tilt = REST_TILT;
                    falling.rate = -rate * BOUNCE;
                    falling.down = Some(Num::ZERO);
                    let tip = falling.base + Basis::about(falling.axis, REST_TILT).apply(Vec3n::Y) * falling.height;
                    if let Some(name) = &tree.ground_impact_effect {
                        effects.write(SpawnEffect::at(name.clone(), tip));
                    }
                } else {
                    (falling.tilt, falling.rate) = (tilt, rate);
                }
            }
            Some(lying) => {
                // The bounce settles back down.
                if falling.rate != Num::ZERO {
                    let (tilt, rate) = fall_step(falling.tilt, falling.rate, falling.height, DT);
                    if tilt >= REST_TILT {
                        (falling.tilt, falling.rate) = (REST_TILT, Num::ZERO);
                    } else {
                        (falling.tilt, falling.rate) = (tilt, rate);
                    }
                }
                let lying = lying + DT;
                falling.down = Some(lying);
                let sinking = ((lying - falling.time_to_live) / SINK_TIME).max(Num::ZERO);
                if sinking >= Num::ONE {
                    commands.entity(e).despawn();
                    continue;
                }
                tf.pos = falling.base - Vec3n::Y * SINK_DEPTH * sinking;
            }
        }
        *tf = Basis::about(falling.axis, falling.tilt).after(&falling.upright).pose_at(tf.pos);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A tree that falls between game headings `from` and `to`, degrees.
    fn tree((from, to): (i16, i16)) -> VegetationTree {
        VegetationTree {
            parents: Vec::new(),
            base_pose: Vec::new(),
            stem_hitpoints: 0.0,
            branch_hitpoints: 0.0,
            stem_width: 0.0,
            stem_stiffness: 0.0,
            stem_stiffness_spread: 0.0,
            stem_stiffness_inherit: 0.0,
            branch_stiffness: 0.0,
            wind_stem: 0.0,
            wind_branch: 0.0,
            wind_micro: 0.0,
            use_impact_threshold: false,
            impact_threshold: 0.0,
            collision_impact_multiplier: 0.0,
            fall_direction: (from.into(), to.into()),
            parts_time_to_live_ms: 0.0,
            tree_fall_effect: None,
            ground_impact_effect: None,
            stem_rip_effect: None,
            client_side_only: false,
        }
    }

    /// Game heading `degrees` (0 at game +Z, 90 at game +X) in Bevy XZ.
    fn heading(degrees: i32) -> Vec2n {
        let (s, c) = (Num::int(degrees) * Num::PI / Num::int(180)).sin_cos();
        Vec2n::new(-s, -c)
    }

    fn near(a: Vec2n, b: Vec2n) -> bool {
        a.distance(b) < Num::ratio(1, 100_000)
    }

    #[test]
    fn a_tree_falls_away_from_what_hit_it_within_its_range() {
        // Full circle: straight away.
        let away = Vec2n::new(n(0.6), n(-0.8));
        assert!(near(fall_direction(&tree((0, 360)), Some(away)), away));
        // Game headings 90..180 only; away is heading 0 (game +Z, Bevy -Z): 90 is closer than 180.
        let t = tree((90, 180));
        assert!(near(fall_direction(&t, Some(Vec2n::new(Num::ZERO, -Num::ONE))), heading(90)));
        // Heading 300 is nearer 180 (120 degrees) than 90 (150).
        assert!(near(fall_direction(&t, Some(heading(300))), heading(180)));
        // Inside the range it stays put; with nothing to fall from, the middle.
        assert!(near(fall_direction(&t, Some(heading(120))), heading(120)));
        assert!(near(fall_direction(&t, None), heading(135)));
    }

    #[test]
    fn a_falling_tree_speeds_up_and_reaches_the_ground_in_a_couple_of_seconds() {
        // A 5 m rod tipped 3 degrees: physics puts it down in about 2 s.
        let (mut theta, mut omega, mut t) = (Num::ratio(5, 100), Num::ZERO, Num::ZERO);
        while theta < Num::FRAC_PI_2 && t < Num::int(10) {
            (theta, omega) = fall_step(theta, omega, Num::int(5), DT);
            t += DT;
        }
        assert!(t >= Num::ratio(3, 2) && t < Num::int(3), "{t:?}");
    }
}

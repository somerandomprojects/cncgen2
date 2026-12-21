//! Ground locomotion, ported from Generals' `Locomotor` (`GeneralsMD/Code/GameEngine/Source/
//! GameLogic/Object/Locomotor.cpp`) and the parts of `PhysicsBehavior` (`PhysicsUpdate.cpp`) it
//! drives: a velocity the locomotor pushes along the unit's facing, lateral friction that kills
//! sideways drift, turning at the turn rate, slowing for turns, and braking into the goal.
//!
//! A simulation tick is one of Generals' logic frames (see [`crate::TICK_HZ`]), so its per-frame
//! fractions (friction) apply once a tick as they are. Speeds here are per second, not per
//! frame: Generals' 0.001 a frame is 0.03 m/s, and a frame's change is the per-second rate × [`DT`].
//!
//! All of it computes in [`Num`]s.

use bevy::prelude::*;

use crate::DT;
use crate::blueprint::Movement;
use crate::num::{Angle, Num, Vec2n};

/// `DEFAULT_LATERAL_FRICTION`, `DEFAULT_FORWARD_FRICTION`: fraction of the velocity lost per frame.
const LATERAL_FRICTION: Num = Num::ratio(15, 100);
const FORWARD_FRICTION: Num = Num::ratio(15, 100);
/// Extra friction in ultra-accurate mode (`setPhysicsOptions`).
const ULTRA_ACCURATE_FRICTION: Num = Num::HALF;
/// `MAX_BRAKING_FACTOR`.
const MAX_BRAKING_FACTOR: Num = Num::int(5);
/// `DONUT_TIME_DELAY_SECONDS`: a wheeled unit circling near its goal this long starts braking.
const DONUT_TIME: Num = Num::ratio(5, 2);
/// `LocomotorTemplate` default for `Braking`, `MinTurnSpeed`.
pub const BIGNUM: Num = Num::int(99999);
/// Generals clamps velocities under 0.001 a frame to zero.
const TINY: Num = Num::ratio(crate::GENERALS_FRAMES_PER_SECOND as i64, 1000);

/// `LocomotorAppearance`: which `moveTowardsPosition*` drives the unit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Appearance {
    /// `LOCO_LEGS_TWO`: infantry.
    Legs,
    /// `LOCO_TREADS`: turns on the spot, slowing the more it has to turn.
    Treads,
    /// `LOCO_WHEELS_FOUR`: turns only while moving.
    Wheels,
    /// `LOCO_HOVER`.
    Hover,
}

/// A locomotor's fixed parameters (`LocomotorTemplate`), in metres and seconds.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Template {
    pub appearance: Appearance,
    /// `Speed`.
    pub max_speed: Num,
    /// `TurnRate`, radians a second.
    pub turn_rate: Num,
    /// `Acceleration`.
    pub acceleration: Num,
    /// `Braking`.
    pub braking: Num,
    /// `MinSpeed`.
    pub min_speed: Num,
    /// `MinTurnSpeed` (wheels).
    pub min_turn_speed: Num,
    /// Heading error at which treads and legs stop to turn: Generals' quarter turn, or the data's
    /// tighter turn-in-place threshold.
    pub turn_in_place: Num,
    /// `CloseEnoughDist`.
    pub close_enough: Num,
    /// Distance in which a wheeled unit circling its goal gives up and brakes (`DONUT_DISTANCE`).
    pub donut_distance: Num,
    /// A pathfind cell, for the distances Generals keeps in cells.
    pub cell: Num,
}

impl Template {
    /// The locomotor for a ground unit's data. Infantry walk whatever the data's locomotion says
    /// (riflemen are `Wheeled` there); wheeled vehicles that can turn in place drive like treads.
    ///
    /// The data has no braking, minimum turn speed or close-enough distance. Braking mirrors the
    /// acceleration, as Generals' stock locomotors pair them; wheels turn at full rate from a
    /// quarter of top speed, the floor `moveTowardsPositionWheels` applies; close enough is
    /// Generals' default, a tenth of a cell.
    pub fn from_movement(m: &Movement, infantry: bool, cell: Num) -> Template {
        let threshold = Num::from_f32(m.turn_in_place_threshold_deg) * Num::PI / Num::int(180);
        let appearance = if infantry || m.locomotion == "Infantry" {
            Appearance::Legs
        } else {
            match m.locomotion.as_str() {
                "Treaded" => Appearance::Treads,
                "Hovering" => Appearance::Hover,
                _ if threshold < Num::PI => Appearance::Treads,
                _ => Appearance::Wheels,
            }
        };
        let (speed, turn_rate, factor) = (Num::from_f32(m.speed), Num::from_f32(m.turn_rate), Num::from_f32(m.acceleration_factor));
        // A rate that small would only overflow the braking distances it divides.
        let instant = m.acceleration == "Instant" || factor < Num::ratio(1, 1000);
        let acceleration = if instant { BIGNUM } else { factor };
        Template {
            appearance,
            max_speed: speed,
            turn_rate: if turn_rate > Num::ZERO { turn_rate } else { Num::int(3) },
            acceleration,
            braking: acceleration,
            min_speed: Num::ZERO,
            min_turn_speed: speed / Num::int(4),
            turn_in_place: threshold.min(Num::FRAC_PI_4),
            close_enough: cell / Num::int(10),
            donut_distance: Num::int(4) * cell,
            cell,
        }
    }
}

/// A unit's position, facing and velocity as the locomotor moves it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Body {
    pub pos: Vec2n,
    /// Facing angle: the unit looks along `(cos, sin)` in (x, z).
    pub angle: Angle,
    pub vel: Vec2n,
}

impl Body {
    pub fn dir(&self) -> Vec2n {
        Vec2n::from_angle(self.angle.0)
    }

    /// `PhysicsBehavior::getForwardSpeed2D`: the velocity along the facing.
    pub fn forward_speed(&self) -> Num {
        self.vel.dot(self.dir())
    }

    /// `scrubVelocity2D`: no faster than `speed`.
    fn scrub(&mut self, speed: Num) {
        if speed < Num::ratio(1, 1000) {
            self.vel = Vec2n::ZERO;
        } else if self.vel.length() > speed {
            self.vel = self.vel.normalize_or_zero() * speed;
        }
    }
}

/// How much of a turn-in-place threshold a heading error is, at most all of it.
fn turn_coeff(rel: Num, threshold: Num) -> Num {
    if rel.abs() >= threshold { Num::ONE } else { rel.abs() / threshold }
}

/// `calcSlowDownDist`.
fn slow_down_dist(cur: Num, desired: Num, braking: Num) -> Num {
    let delta = cur - desired;
    if delta <= Num::ZERO {
        return Num::ZERO;
    }
    delta * delta / braking.abs() * Num::HALF * Num::ratio(105, 100)
}

/// A locomotor's running state (`Locomotor`).
#[derive(Component, Debug, Clone)]
pub struct Locomotor {
    pub template: Template,
    /// `IS_BRAKING`: closing on the goal; position moves straight at it instead of by physics.
    braking: bool,
    braking_factor: Num,
    /// Seconds left before a wheeled unit circling near its goal brakes (`m_donutTimer`).
    donut: Num,
    /// `ULTRA_ACCURATE`: double turn rate and extra friction, for exact positioning.
    pub ultra_accurate: bool,
    /// `NO_SLOW_DOWN_AS_APPROACHING_DEST`.
    pub no_slow_down: bool,
    /// The motive force was applied this step (`isMotive`).
    motive: bool,
}

impl Locomotor {
    pub fn new(template: Template) -> Locomotor {
        Locomotor { template, braking: false, braking_factor: Num::ONE, donut: DONUT_TIME, ultra_accurate: false, no_slow_down: false, motive: false }
    }

    /// `Locomotor::startMove`.
    pub fn start_move(&mut self) {
        self.donut = DONUT_TIME;
    }

    /// `getMaxTurnRate`: doubled when ultra-accurate.
    fn turn_rate(&self) -> Num {
        if self.ultra_accurate { self.template.turn_rate * Num::TWO } else { self.template.turn_rate }
    }

    /// Turns toward `goal` by at most `rate * DT` (`rotateObjAroundLocoPivot` with no pivot);
    /// returns the heading error before turning, and whether it is still turning.
    fn rotate_towards(&self, body: &mut Body, goal: Vec2n, rate: Num) -> (Num, bool) {
        let desired = Angle::wrap((goal - body.pos).to_angle());
        let rel = desired.diff(body.angle);
        let max = rate * DT;
        body.angle = body.angle.turned(rel.clamp(-max, max));
        (rel, rel.abs() > max)
    }

    /// Changes the forward speed toward `goal_speed` at the acceleration (or `brake` when slowing),
    /// no further than the goal speed, along `dir`.
    fn drive(body: &mut Body, actual: Num, goal_speed: Num, accel: Num, brake: Num, dir: Vec2n) {
        let delta = goal_speed - actual;
        if delta == Num::ZERO {
            return;
        }
        let change = if delta > Num::ZERO { (accel * DT).min(delta) } else { (-brake * DT).max(delta) };
        body.vel += dir * change;
    }

    /// `locoUpdate_moveTowardsPosition` and the frame's physics: steers `body` toward `goal`, which
    /// is `dist` along the path from the end, at up to `desired` speed. `blocked` says a unit is in
    /// the way; it comes back true while the unit, held up, is still turning.
    pub fn move_towards(&mut self, body: &mut Body, goal: Vec2n, dist: Num, desired: Num, blocked: &mut bool) {
        let t = self.template;
        // `OBJECT_STATUS_BRAKING` as the last step left it.
        let was_braking = self.braking;
        let desired = desired.min(t.max_speed);
        let stop_dist = t.max_speed / t.braking * t.max_speed / Num::TWO;
        if dist > t.cell && dist > stop_dist {
            self.braking = false;
            self.braking_factor = Num::ONE;
        }
        let mut dist = dist;
        let straight = goal.distance(body.pos);
        if straight > dist {
            if straight > Num::TWO * dist {
                self.braking = true;
            }
            dist = straight;
        }
        self.motive = true;
        if *blocked && desired > body.vel.length() {
            *blocked = false;
        }
        if *blocked {
            body.scrub(desired);
            let (_, turning) = self.rotate_towards(body, goal, self.turn_rate());
            *blocked = turning;
            self.integrate(body, None);
            return;
        }
        match t.appearance {
            Appearance::Legs => self.legs(body, goal, dist, desired),
            Appearance::Treads => self.treads(body, goal, dist, desired),
            Appearance::Wheels => self.wheels(body, goal, dist, desired),
            Appearance::Hover => self.other(body, goal, dist, desired),
        }
        // Braking units close straight in on the goal at their forward speed (at least a cell a
        // second), not by physics, so they end exactly on it.
        let cheat = was_braking.then(|| {
            let to = goal - body.pos;
            let d = to.length();
            (d > Num::ratio(1, 1000)).then(|| to / d * (body.forward_speed().abs().max(t.cell)).min(d / DT))
        });
        self.integrate(body, cheat.flatten());
    }

    /// `locoUpdate_maintainCurrentPosition` for ground locomotors (`maintainCurrentPositionOther`):
    /// stop where it is.
    pub fn maintain(&mut self, body: &mut Body) {
        self.braking = false;
        self.donut = DONUT_TIME;
        self.motive = false;
        body.scrub(Num::ZERO);
        self.integrate(body, None);
    }

    /// `PhysicsBehavior::update` on the ground: friction, then the velocity moves the unit (unless
    /// it is braking, when `cheat` does).
    fn integrate(&mut self, body: &mut Body, cheat: Option<Vec2n>) {
        let extra = if self.ultra_accurate { ULTRA_ACCURATE_FRICTION } else { Num::ZERO };
        let keep = |f: Num| Num::ONE - (f + extra).clamp(Num::ratio(1, 100), Num::ratio(99, 100));
        let dir = body.dir();
        let lateral = dir.perp();
        let side = body.vel.dot(lateral);
        let mut forward = body.vel.dot(dir);
        if !self.motive {
            forward *= keep(FORWARD_FRICTION);
        }
        let side = side * keep(LATERAL_FRICTION);
        body.vel = dir * forward + lateral * side;
        if body.vel.x.abs() < TINY {
            body.vel.x = Num::ZERO;
        }
        if body.vel.y.abs() < TINY {
            body.vel.y = Num::ZERO;
        }
        // The cheat belongs to a locomotor that was braking at the start of the step; physics moves
        // only one that isn't braking at its end.
        if let Some(step) = cheat {
            body.pos += step * DT;
        }
        if !self.braking {
            body.pos += body.vel * DT;
        }
    }

    /// `moveTowardsPositionLegs`.
    fn legs(&mut self, body: &mut Body, goal: Vec2n, dist: Num, desired: Num) {
        let t = self.template;
        let actual = body.forward_speed();
        let (rel, _) = self.rotate_towards(body, goal, self.turn_rate());
        let coeff = turn_coeff(rel, t.turn_in_place);
        let mut goal_speed = (Num::ONE - coeff) * desired;
        if dist < slow_down_dist(actual, t.min_speed, t.braking) && !self.no_slow_down {
            goal_speed = t.min_speed;
        }
        Self::drive(body, actual, goal_speed, t.acceleration, t.braking, body.dir());
    }

    /// `moveTowardsPositionTreads`.
    fn treads(&mut self, body: &mut Body, goal: Vec2n, dist: Num, desired: Num) {
        let t = self.template;
        let (rel, _) = self.rotate_towards(body, goal, self.turn_rate());
        let coeff = turn_coeff(rel, t.turn_in_place);
        let mut goal_speed = (Num::ONE - coeff) * desired;
        let actual = body.forward_speed();
        let slow_time = actual / t.braking;
        let slow_dist = actual / Num::ratio(3, 2) * slow_time;
        if body.pos.distance_squared(goal) < (Num::TWO * t.cell).powi(2) && coeff > Num::ratio(5, 100) {
            goal_speed = actual * Num::ratio(6, 10);
        }
        if dist < slow_dist && !self.braking && !self.no_slow_down {
            self.braking = true;
            self.braking_factor = Num::ratio(11, 10);
        }
        if dist > t.cell && dist > Num::TWO * slow_dist {
            self.braking = false;
        }
        if self.braking {
            // (slow / dist)², at most the maximum: past three times the distance it is that anyway,
            // and the ratio would leave the number range as the distance runs out.
            self.braking_factor =
                if slow_dist >= dist * Num::int(3) { MAX_BRAKING_FACTOR } else { (slow_dist / dist).powi(2).min(MAX_BRAKING_FACTOR) };
            goal_speed = Self::braking_speed(actual, t.braking, slow_dist, dist);
        }
        let brake = self.braking_factor * t.braking;
        Self::drive(body, actual, goal_speed, t.acceleration, brake, body.dir());
    }

    /// The braking branch's goal speed: shed the braking per frame when the stop is short, half of
    /// it when nearly so, else hold speed. Generals takes a frame's braking off: the
    /// braking per second times a frame.
    fn braking_speed(actual: Num, braking: Num, slow_dist: Num, dist: Num) -> Num {
        let per_frame = braking * DT;
        if slow_dist > dist {
            (actual - per_frame).max(Num::ZERO)
        } else if slow_dist > dist * Num::ratio(3, 4) {
            (actual - per_frame / Num::TWO).max(Num::ZERO)
        } else {
            actual
        }
    }

    /// `moveTowardsPositionWheels`, forward only (`CanMoveBackwards` is off by default).
    fn wheels(&mut self, body: &mut Body, goal: Vec2n, dist: Num, desired: Num) {
        let t = self.template;
        let max_turn = self.turn_rate();
        let turn_speed = t.min_turn_speed.max(t.max_speed / Num::int(4));
        let rel = Angle::wrap((goal - body.pos).to_angle()).diff(body.angle);
        let mut desired = desired;
        if rel.abs() > Num::PI / Num::int(20) && desired > turn_speed {
            desired = turn_speed;
        }
        let mut goal_speed = desired;
        let actual = body.forward_speed();
        // Generals adds one frame's time and travel.
        let slow_time = actual / t.braking + DT;
        let slow_dist = actual / Num::ratio(3, 2) * slow_time + actual * DT;
        let effective = slow_dist.max(t.cell);
        if dist < effective && !self.braking && !self.no_slow_down {
            self.braking = true;
            self.braking_factor = Num::ratio(11, 10);
        }
        if dist > t.cell && dist > Num::TWO * slow_dist {
            self.braking = false;
        }
        if dist > t.donut_distance {
            self.donut = DONUT_TIME;
        } else {
            self.donut -= DT;
            if self.donut < Num::ZERO {
                self.braking = true;
            }
        }
        if self.braking {
            self.braking_factor = Num::ONE;
            goal_speed = Self::braking_speed(actual, t.braking, slow_dist, dist);
        }
        // Wheels turn only while moving: full rate from the turn speed up.
        let turn_factor = if actual.abs() >= turn_speed { Num::ONE } else { (actual / turn_speed).abs() };
        self.rotate_towards(body, goal, turn_factor * max_turn);
        let brake = self.braking_factor * t.braking;
        Self::drive(body, actual, goal_speed, t.acceleration, brake, body.dir());
    }

    /// `moveTowardsPositionOther` (and so `moveTowardsPositionHover`).
    fn other(&mut self, body: &mut Body, goal: Vec2n, dist: Num, desired: Num) {
        let t = self.template;
        let actual = body.forward_speed();
        self.rotate_towards(body, goal, self.turn_rate());
        let mut goal_speed = desired;
        if !self.no_slow_down && dist < slow_down_dist(actual, t.min_speed, t.braking) {
            goal_speed = t.min_speed;
        }
        Self::drive(body, actual, goal_speed, t.acceleration, t.braking, body.dir());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::num::n;

    fn v(x: i32, y: i32) -> Vec2n {
        Vec2n::new(Num::int(x), Num::int(y))
    }

    fn tol() -> Num {
        n(1e-4)
    }

    fn template(appearance: Appearance) -> Template {
        Template {
            appearance,
            max_speed: n(10.0),
            turn_rate: n(3.0),
            acceleration: n(20.0),
            braking: n(20.0),
            min_speed: n(0.0),
            min_turn_speed: n(2.5),
            turn_in_place: Num::FRAC_PI_4,
            close_enough: n(0.4),
            donut_distance: n(16.0),
            cell: n(4.0),
        }
    }

    fn body(angle: Num, speed: Num) -> Body {
        Body { pos: Vec2n::ZERO, angle: Angle::wrap(angle), vel: Vec2n::from_angle(angle) * speed }
    }

    #[test]
    fn acceleration_is_capped_per_step_and_stops_at_the_goal_speed() {
        let mut loco = Locomotor::new(template(Appearance::Treads));
        let mut b = body(Num::ZERO, Num::ZERO);
        let mut blocked = false;
        loco.move_towards(&mut b, v(500, 0), n(500.0), n(10.0), &mut blocked);
        // 20 m/s² for a frame.
        assert!(b.forward_speed().abs_diff_eq(Num::ratio(20, 30), tol()), "{:?}", b.forward_speed());
        for _ in 0..60 {
            loco.move_towards(&mut b, v(500, 0), n(500.0), n(10.0), &mut blocked);
        }
        assert!(b.forward_speed().abs_diff_eq(Num::int(10), tol()), "never past the top speed: {:?}", b.forward_speed());
    }

    #[test]
    fn treads_slow_in_proportion_to_the_turn_and_stop_to_turn_past_a_quarter_turn() {
        // Treads: goal speed (1 - |error| / 45°) x desired; error measured before this step's turn.
        let goal_speed_after = |angle: Num| {
            let mut loco = Locomotor::new(Template { acceleration: BIGNUM, braking: BIGNUM, turn_rate: Num::ZERO, ..template(Appearance::Treads) });
            let mut b = body(angle, Num::ZERO);
            loco.move_towards(&mut b, v(1000, 0), n(1000.0), n(10.0), &mut false);
            b.forward_speed()
        };
        let tol = n(1e-3);
        assert!(goal_speed_after(Num::ZERO).abs_diff_eq(Num::int(10), tol));
        let eighth = Num::FRAC_PI_4 / Num::TWO;
        assert!(goal_speed_after(eighth).abs_diff_eq(Num::int(5), tol), "{:?}", goal_speed_after(eighth));
        assert!(goal_speed_after(Num::FRAC_PI_4 + Num::ratio(1, 10)).abs_diff_eq(Num::ZERO, tol));
        assert!(goal_speed_after(Num::PI * Num::ratio(3, 4)).abs_diff_eq(Num::ZERO, tol));
    }

    #[test]
    fn turning_is_limited_to_the_turn_rate() {
        let mut loco = Locomotor::new(template(Appearance::Legs));
        let mut b = body(Num::FRAC_PI_2, Num::ZERO);
        loco.move_towards(&mut b, v(100, 0), n(100.0), n(10.0), &mut false);
        assert!(b.angle.0.abs_diff_eq(Num::FRAC_PI_2 - Num::ratio(3, 30), tol()), "{:?}", b.angle);
        // Ultra-accurate locomotors turn twice as fast.
        let mut loco = Locomotor { ultra_accurate: true, ..Locomotor::new(template(Appearance::Legs)) };
        let mut b = body(Num::FRAC_PI_2, Num::ZERO);
        loco.move_towards(&mut b, v(100, 0), n(100.0), n(10.0), &mut false);
        assert!(b.angle.0.abs_diff_eq(Num::FRAC_PI_2 - Num::ratio(6, 30), tol()), "{:?}", b.angle);
    }

    #[test]
    fn wheels_only_turn_while_moving() {
        let mut loco = Locomotor::new(template(Appearance::Wheels));
        let mut b = body(Num::FRAC_PI_2, Num::ZERO);
        loco.move_towards(&mut b, v(100, 0), n(100.0), n(10.0), &mut false);
        assert_eq!(b.angle, Angle::wrap(Num::FRAC_PI_2), "standing still, it can't turn");
        // At half the turn speed, half the turn rate.
        let mut b = body(Num::FRAC_PI_2, n(1.25));
        loco.move_towards(&mut b, v(100, 0), n(100.0), n(10.0), &mut false);
        assert!(b.angle.0.abs_diff_eq(Num::FRAC_PI_2 - Num::ratio(15, 300), tol()), "{:?}", b.angle);
        // Turning more than 9°, it doesn't go faster than the turn speed (a quarter of top speed).
        let mut b = body(Num::HALF, n(2.5));
        loco.move_towards(&mut b, v(100, 0), n(100.0), n(10.0), &mut false);
        assert!(b.forward_speed() <= n(2.5) + tol(), "{:?}", b.forward_speed());
    }

    #[test]
    fn lateral_friction_kills_sideways_drift() {
        let mut loco = Locomotor::new(template(Appearance::Legs));
        let mut b = Body { pos: Vec2n::ZERO, angle: Angle::ZERO, vel: v(0, 3) };
        loco.integrate(&mut b, None);
        // 15% of the sideways velocity a frame.
        let kept = Num::ratio(85, 100);
        assert!(b.vel.y.abs_diff_eq(Num::int(3) * kept, tol()), "{:?}", b.vel.y);
        loco.integrate(&mut b, None);
        loco.integrate(&mut b, None);
        assert!(b.vel.y.abs_diff_eq(Num::int(3) * kept.powi(3), tol()), "compounds frame by frame: {:?}", b.vel.y);
    }

    #[test]
    fn braking_units_close_straight_on_the_goal() {
        let mut loco = Locomotor::new(template(Appearance::Treads));
        let mut b = body(Num::ZERO, Num::int(5));
        let mut blocked = false;
        // Treads start braking inside (speed / 1.5) x (speed / braking): 0.83 m at 5 m/s. Half a
        // metre out, it brakes...
        let goal = Vec2n::new(Num::HALF, Num::ZERO);
        loco.move_towards(&mut b, goal, n(0.5), n(10.0), &mut blocked);
        assert!(loco.braking);
        // ...and from then on moves straight at the goal, never past it.
        for _ in 0..120 {
            let left = (goal.x - b.pos.x).max(Num::ZERO);
            loco.move_towards(&mut b, goal, left, n(10.0), &mut blocked);
            assert!(b.pos.x <= goal.x + tol(), "overshot: {:?}", b.pos.x);
        }
        assert!(b.pos.distance(goal) < n(1e-3), "{:?}", b.pos);
    }

    #[test]
    fn a_wheeled_unit_held_near_its_goal_brakes_into_it() {
        let mut loco = Locomotor::new(template(Appearance::Wheels));
        let mut b = body(Num::ZERO, Num::ZERO);
        let goal = v(6, 0);
        // Held still within the donut distance past the donut time...
        for _ in 0..90 {
            loco.move_towards(&mut b, goal, n(6.0), n(0.0), &mut false);
        }
        assert!(loco.braking, "gave up circling");
        // ...it closes straight in once it may move.
        for _ in 0..300 {
            let d = b.pos.distance(goal);
            loco.move_towards(&mut b, goal, d, n(10.0), &mut false);
        }
        assert!(b.pos.distance(goal) < Num::ratio(1, 100), "{:?}", b.pos);
    }

    #[test]
    fn blocked_units_slow_to_the_allowed_speed_and_turn() {
        let mut loco = Locomotor::new(template(Appearance::Treads));
        let mut b = body(Num::ZERO, Num::int(8));
        let mut blocked = true;
        loco.move_towards(&mut b, v(0, 100), n(100.0), n(2.0), &mut blocked);
        assert!(b.vel.length() <= Num::TWO + tol(), "{:?}", b.vel.length());
        assert!(blocked, "still turning toward the goal");
    }

    #[test]
    fn the_data_picks_the_locomotor() {
        let m = Movement {
            speed: 11.0,
            turn_rate: 3.0,
            turn_in_place_threshold_deg: 180.0,
            acceleration: "Slow".into(),
            acceleration_factor: 8.25,
            radius: 3.5,
            locomotion: "Treaded".into(),
            crusher: "HeavyCrusher".into(),
            air_ceiling: 0.0,
            pathfinding_type: None,
        };
        let t = Template::from_movement(&m, false, n(4.0));
        assert_eq!((t.appearance, t.max_speed, t.acceleration, t.braking), (Appearance::Treads, n(11.0), n(8.25), n(8.25)));
        assert_eq!(t.turn_in_place, Num::FRAC_PI_4, "Generals' quarter turn unless the data's is tighter");
        let wheeled = Movement { locomotion: "Wheeled".into(), ..m.clone() };
        assert_eq!(Template::from_movement(&wheeled, false, n(4.0)).appearance, Appearance::Wheels);
        let pivots = Movement { turn_in_place_threshold_deg: 15.0, ..wheeled.clone() };
        let t = Template::from_movement(&pivots, false, n(4.0));
        assert_eq!(t.appearance, Appearance::Treads);
        assert!(t.turn_in_place.abs_diff_eq(Num::PI / Num::int(12), n(1e-6)));
        assert_eq!(Template::from_movement(&wheeled, true, n(4.0)).appearance, Appearance::Legs, "infantry walk");
        let instant = Movement { acceleration: "Instant".into(), acceleration_factor: 0.0, ..m };
        assert_eq!(Template::from_movement(&instant, false, n(4.0)).acceleration, BIGNUM);
    }
}

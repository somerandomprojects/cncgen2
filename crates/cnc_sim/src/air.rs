//! Fixed-wing aircraft and their airfields, after Generals' `JetAIUpdate` and
//! `ParkingPlaceBehavior`: each plane owns a parking place at the airfield that built it. It
//! waits there until its magazine is full, takes off when ordered, flies attack runs with its
//! drive-by weapons, returns to land when out of ammunition, and reloads on the ground.
//!
//! Flight uses the blueprint's movement data: `MovementRate` as cruise speed, `TurnRate`,
//! `AccelerationFactor` (or instant), `AirCeiling` as cruise height and `MaxBankAngle`. The
//! airfield's parking places are its `ExclusiveProductionItems`.

use bevy::prelude::*;

use crate::lookup::LookupMap;
use crate::num::{Angle, Num, Vec2n, Vec3n, n};
use crate::pose::{Basis, Pose, yaw_facing};

use super::ammo::Ammo;
use super::animation::Dying;
use super::orders::{Order, OrderKind};
use super::units::{AttackTarget, FireArc, Flying, ForcedTarget, Health, HoldFire, MoveTarget, PlayerId, Speed, Unit};
use super::{DT, GameData, MAP_HALF, SimId, SimTick, Step};
use crate::blueprint::{ExclusiveSlot, Movement, UnitDef};

/// Half-angle ahead of the nose a drive-by weapon fires in, degrees. The data has no firing
/// cone; this keeps bombs and missiles to the pass over the target.
pub const DRIVE_BY_ARC_DEG: Num = Num::int(30);
/// Climb and glide slope, degrees.
const CLIMB_ANGLE_DEG: Num = Num::int(14);
/// The landing approach starts this many turn radii out from the parking place.
const APPROACH_TURNS: Num = Num::int(3);
/// A plane that reaches the approach gate off its line flies this many turn radii further out
/// before turning in again.
const GO_AROUND_TURNS: Num = Num::int(6);
/// Cosine of the largest angle off the approach line a landing may start at (45°).
const LINED_UP_COS: Num = Num::ratio(7_071_067_812, 10_000_000_000);
/// After passing over its target a plane flies on this many turn radii before turning back.
const EXTEND_TURNS: Num = Num::ratio(5, 2);
/// Slowest a plane flies on its landing roll, m/s.
const TOUCHDOWN_SPEED: Num = Num::int(8);
/// How fast a plane rolls into and out of its bank, per second of the way still to go.
const BANK_RATE: Num = Num::int(4);
/// Fastest climb or descent toward the ceiling once airborne, m/s.
const CRUISE_CLIMB: Num = Num::int(10);

fn radians(deg: Num) -> Num {
    deg * Num::PI / Num::int(180)
}

/// An airfield's parking places.
#[derive(Component, Debug, Clone)]
pub struct Airfield {
    pub slots: Vec<Slot>,
    /// Way parked planes face, relative to the airfield: toward its natural rally point, which
    /// the data puts on the axis between the two places.
    pub facing: Option<Vec3n>,
}

#[derive(Debug, Clone)]
pub struct Slot {
    /// Relative to the airfield, Bevy space.
    pub offset: Vec3n,
    pub types: Vec<String>,
    pub occupant: Option<Entity>,
    pub kill_occupant: bool,
}

impl Airfield {
    pub fn new(slots: &[ExclusiveSlot], natural_rally: Option<Vec3n>) -> Self {
        Airfield {
            slots: slots
                .iter()
                .map(|s| Slot {
                    offset: Vec3n::from_vec3(s.spawn_point),
                    types: s.types.clone(),
                    occupant: None,
                    kill_occupant: s.kill_occupier_on_producer_death,
                })
                .collect(),
            facing: natural_rally.map(|r| r.with_y(Num::ZERO)).filter(|r| r.length_squared() > Num::ratio(1, 10_000)),
        }
    }

    /// Whether any parking place takes `unit`.
    pub fn takes(&self, unit: &str) -> bool {
        self.slots.iter().any(|s| s.types.iter().any(|t| t == unit))
    }

    pub fn free_slot(&self, unit: &str) -> Option<u32> {
        self.slots.iter().position(|s| s.occupant.is_none() && s.types.iter().any(|t| t == unit)).map(|i| i as u32)
    }

    /// Whether `unit` can be queued with `queued` already waiting: like Generals' parking-place
    /// check, every queued plane will need a place of its own.
    pub fn has_room(&self, unit: &str, queued: &[String]) -> bool {
        let free = self.slots.iter().filter(|s| s.occupant.is_none() && s.types.iter().any(|t| t == unit)).count();
        let waiting = queued.iter().filter(|q| self.takes(q)).count();
        free > waiting
    }

    /// World position of a parking place and the way (on the ground) a parked plane faces: toward
    /// the natural rally point, else out from the airfield's centre through the place.
    pub fn pose(&self, airfield: &Pose, slot: u32) -> (Vec3n, Vec2n) {
        let offset = self.slots[slot as usize].offset;
        let local = self.facing.unwrap_or(offset);
        let basis = Basis::of(airfield);
        let outward = basis.apply(local).xz().normalize_or(airfield.forward_xz());
        (airfield.pos + basis.apply(offset), outward)
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Phase {
    Parked,
    TakingOff,
    Airborne,
    /// Gliding from `from` down to the parking place.
    Landing {
        from: Vec3n,
        height: Num,
    },
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Mission {
    /// Parked, or circling `Some` point.
    Idle(Option<Vec3n>),
    Move(Vec3n),
    Attack {
        target: Entity,
        /// Flying on past the target before turning in again.
        extending: bool,
    },
    /// Back to the parking place; `outbound` while flying out to line up with it.
    Return {
        outbound: bool,
    },
}

/// A fixed-wing aircraft.
#[derive(Component, Debug, Clone)]
pub struct Jet {
    /// The airfield and parking place it belongs to.
    pub home: Option<(Entity, u32)>,
    pub phase: Phase,
    pub mission: Mission,
    pub speed: Num,
    pub altitude: Num,
    /// Heading about +Y; 0 faces -Z.
    pub yaw: Angle,
    /// Roll, radians, positive banking left.
    pub bank: Num,
    pub cruise_speed: Num,
    /// Radians per second, positive.
    pub turn_rate: Num,
    /// m/s²; `None` for `AccelerationType_Instant`.
    pub acceleration: Option<Num>,
    pub ceiling: Num,
    /// Radians.
    pub max_bank: Num,
}

impl Jet {
    pub fn new(def: &UnitDef) -> Self {
        Jet::from_data(def.movement.as_ref(), def.max_bank_deg.map(n))
    }

    fn from_data(movement: Option<&Movement>, max_bank_deg: Option<Num>) -> Self {
        let positive = |x: &Num| *x > Num::ZERO;
        let factor = movement.map_or(Num::ZERO, |m| n(m.acceleration_factor));
        Jet {
            home: None,
            phase: Phase::Parked,
            mission: Mission::Idle(None),
            speed: Num::ZERO,
            altitude: Num::ZERO,
            yaw: Angle::ZERO,
            bank: Num::ZERO,
            cruise_speed: movement.map_or(Num::int(50), |m| n(m.speed)),
            turn_rate: movement.map(|m| n(m.turn_rate)).filter(positive).unwrap_or(Num::ONE),
            acceleration: Some(factor).filter(|f| movement.is_some_and(|m| m.acceleration != "Instant") && positive(f)),
            ceiling: movement.map(|m| n(m.air_ceiling)).filter(positive).unwrap_or(Num::int(26)),
            max_bank: radians(max_bank_deg.unwrap_or(Num::int(30))),
        }
    }

    /// Radius of the tightest turn at cruise speed.
    pub fn turn_radius(&self) -> Num {
        self.cruise_speed / self.turn_rate
    }

    pub fn airborne(&self) -> bool {
        self.phase != Phase::Parked
    }

    /// The speed one tick on, accelerating toward cruise.
    fn accelerated(&self) -> Num {
        match self.acceleration {
            Some(a) => (self.speed + a * DT).min(self.cruise_speed),
            None => self.cruise_speed,
        }
    }
}

/// Heading (about +Y, 0 = -Z) of a horizontal direction.
pub fn yaw_of(dir: Vec2n) -> Angle {
    yaw_facing(dir)
}

pub fn heading(yaw: Angle) -> Vec2n {
    let (s, c) = yaw.sin_cos();
    Vec2n::new(-s, -c)
}

/// Whether a point has slipped inside the turn: close and behind, where turning toward it would
/// only circle it.
pub fn overshot(forward: Vec2n, to_point: Vec2n, turn_radius: Num) -> bool {
    to_point.length() < turn_radius * Num::TWO && forward.dot(to_point) < Num::ZERO
}

/// Attack-run phase: inbound until the target passes under or behind the nose, then extend
/// until `extend` away so the turn back lines up a fresh pass.
pub fn run_extending(extending: bool, forward: Vec2n, to_target: Vec2n, extend: Num) -> bool {
    let distance = to_target.length();
    if extending { distance < extend } else { distance < extend * Num::HALF && forward.dot(to_target) < Num::ZERO }
}

pub fn plugin(app: &mut App) {
    app.add_systems(FixedUpdate, jet_orders.in_set(Step::Input).after(super::orders::apply_moves))
        .add_systems(FixedUpdate, (free_places, fly_jets, scrap_parked_with_airfield).chain().in_set(Step::Movement));
}

/// Player orders as jets understand them: move, attack, or (on an own airfield) return.
fn jet_orders(
    mut commands: Commands,
    mut orders: MessageReader<Order>,
    mut jets: Query<(&mut Jet, &Unit, &PlayerId, &mut AttackTarget, &mut MoveTarget)>,
    mut airfields: Query<(Entity, &PlayerId, &mut Airfield), Without<Jet>>,
) {
    for order in orders.read() {
        let Ok((mut jet, unit, team, mut atk, mut mv)) = jets.get_mut(order.unit) else { continue };
        mv.0 = None;
        commands.entity(order.unit).remove::<ForcedTarget>();
        match order.kind {
            OrderKind::Move(p) => {
                jet.mission = Mission::Move(p);
                atk.0 = None;
            }
            OrderKind::Attack(target) => {
                jet.mission = Mission::Attack { target, extending: false };
                atk.0 = Some(target);
                commands.entity(order.unit).insert(ForcedTarget);
            }
            OrderKind::Enter(airfield) => {
                // Re-home to another own airfield with room; landing is otherwise at home.
                if jet.home.is_none_or(|(home, _)| home != airfield)
                    && let Ok((field, owner, parking)) = airfields.get(airfield)
                    && owner == team
                    && let Some(slot) = parking.free_slot(&unit.def)
                {
                    if let Some((old, index)) = jet.home
                        && let Ok((.., mut old_parking)) = airfields.get_mut(old)
                    {
                        old_parking.slots[index as usize].occupant = None;
                    }
                    let Ok((.., mut parking)) = airfields.get_mut(field) else { continue };
                    parking.slots[slot as usize].occupant = Some(order.unit);
                    jet.home = Some((field, slot));
                }
                if jet.airborne() {
                    jet.mission = Mission::Return { outbound: false };
                }
                atk.0 = None;
            }
            OrderKind::Repair(_) | OrderKind::Resume(_) => {}
        }
    }
}

type JetItem<'a> = (
    Entity,
    &'a SimId,
    &'a mut Pose,
    &'a mut Jet,
    &'a mut Speed,
    &'a Unit,
    &'a PlayerId,
    Option<&'a mut Ammo>,
    &'a mut AttackTarget,
    Has<ForcedTarget>,
    Option<&'a mut Flying>,
);

/// Flies every jet one step: takeoff, cruise, attack runs, the return and landing, and the
/// reload on the ground.
fn fly_jets(
    mut commands: Commands,
    tick: Res<SimTick>,
    data: Res<GameData>,
    mut sets: ParamSet<(Query<(Entity, &Pose), (With<Unit>, With<Health>)>, Query<JetItem>)>,
    mut airfields: Query<(Entity, &SimId, &Pose, &PlayerId, &mut Airfield), Without<Jet>>,
) {
    // Lookup-only: read by attack target.
    let positions: LookupMap<Entity, Vec3n> = sets.p0().iter().map(|(e, tf)| (e, tf.pos)).collect();
    let bound = MAP_HALF;
    let flight_bound = bound * Num::ratio(13, 10);
    let climb = radians(CLIMB_ANGLE_DEG);
    let climb_slope = {
        let (s, c) = climb.sin_cos();
        s / c
    };
    let bank_step = (BANK_RATE * DT).min(Num::ONE);
    for (e, _, mut tf, mut jet, mut speed, unit, team, mut ammo, mut atk, forced, mut flying) in sets.p1().iter_mut().sort::<&SimId>() {
        let jet = &mut *jet;
        let mut entity = commands.entity(e);
        let radius = jet.turn_radius();
        let pos = tf.pos;
        // A lost airfield: find another own one with room, or circle until one turns up.
        if jet.home.is_none_or(|(field, _)| airfields.get(field).is_err()) {
            jet.home = airfields.iter_mut().sort::<&SimId>().filter(|(.., t, _)| *t == team).find_map(|(field, _, _, _, mut parking)| {
                let slot = parking.free_slot(&unit.def)?;
                parking.slots[slot as usize].occupant = Some(e);
                Some((field, slot))
            });
        }
        let home = jet.home.and_then(|(field, slot)| airfields.get(field).ok().map(|(_, _, ftf, _, parking)| parking.pose(ftf, slot)));
        let was = (jet.phase, jet.mission);

        match jet.phase {
            Phase::Parked => {
                jet.speed = Num::ZERO;
                jet.bank = Num::ZERO;
                if let Some(ammo) = ammo.as_deref_mut().filter(|a| !a.is_full()) {
                    ammo.reload(DT);
                    if ammo.is_full() {
                        debug!("{}s: jet {e} reloaded", tick.secs());
                    }
                }
                if let Some((_, outward)) = home {
                    jet.yaw = jet.yaw.toward(yaw_of(outward), jet.turn_rate * DT);
                }
                let wants_air = matches!(jet.mission, Mission::Move(_) | Mission::Attack { .. });
                // Like JetAIUpdate, a pending order waits until reloading is done.
                if wants_air && ammo.as_deref().is_none_or(Ammo::is_full) {
                    jet.phase = Phase::TakingOff;
                    entity.insert(Flying { cruise: jet.ceiling, altitude: Num::ZERO });
                } else if let Mission::Return { .. } = jet.mission {
                    jet.mission = Mission::Idle(None);
                }
            }
            Phase::TakingOff => {
                jet.speed = jet.accelerated();
                jet.altitude += jet.speed * DT * climb_slope;
                if jet.altitude >= jet.ceiling {
                    jet.altitude = jet.ceiling;
                    jet.phase = Phase::Airborne;
                    entity.remove::<HoldFire>();
                }
            }
            Phase::Airborne => {
                jet.speed = jet.accelerated();
                if ammo.as_deref().is_some_and(Ammo::is_empty) && !matches!(jet.mission, Mission::Return { .. }) {
                    jet.mission = Mission::Return { outbound: false };
                    atk.0 = None;
                    entity.remove::<ForcedTarget>();
                }
                // Patrolling planes take on what they spot, like the Generals guard state.
                if let (Mission::Idle(_), Some(target)) = (jet.mission, atk.0)
                    && ammo.as_deref().is_none_or(Ammo::can_fire)
                {
                    jet.mission = Mission::Attack { target, extending: false };
                }
                let forward = heading(jet.yaw);
                let here = pos.xz();
                let goal = match jet.mission {
                    Mission::Idle(center) => {
                        let center = center.unwrap_or(pos);
                        jet.mission = Mission::Idle(Some(center));
                        // Circle left around the point at one and a half turn radii.
                        let out = (here - center.xz()).normalize_or(forward);
                        center.xz() + out.rotate(-Num::ratio(9, 10)) * radius * Num::ratio(3, 2)
                    }
                    Mission::Move(p) => {
                        if here.distance(p.xz()) < radius || overshot(forward, p.xz() - here, radius) {
                            jet.mission = Mission::Idle(Some(p));
                        }
                        p.xz()
                    }
                    Mission::Attack { target, extending } => match positions.get(&target) {
                        Some(t) => {
                            atk.0 = Some(target);
                            let extending = run_extending(extending, forward, t.xz() - here, radius * EXTEND_TURNS);
                            jet.mission = Mission::Attack { target, extending };
                            if extending { here + forward * radius } else { t.xz() }
                        }
                        None => {
                            jet.mission = Mission::Idle(Some(pos));
                            if forced {
                                entity.remove::<ForcedTarget>();
                            }
                            atk.0 = None;
                            here + forward * radius
                        }
                    },
                    Mission::Return { outbound } => match home {
                        Some((slot, outward)) => {
                            let gate = slot.xz() + outward * radius * APPROACH_TURNS;
                            // Far enough out that the turn back leaves the plane lined up.
                            let far = (gate + outward * radius * GO_AROUND_TURNS).clamp(Vec2n::splat(-bound), Vec2n::splat(bound));
                            let aligned = forward.dot(-outward) > LINED_UP_COS;
                            let at_gate = here.distance(gate) < radius * Num::ratio(3, 5);
                            if outbound {
                                if here.distance(far) < radius {
                                    jet.mission = Mission::Return { outbound: false };
                                }
                                far
                            } else {
                                if at_gate || overshot(forward, gate - here, radius) {
                                    if aligned && at_gate {
                                        jet.phase = Phase::Landing { from: pos, height: jet.altitude };
                                    } else {
                                        jet.mission = Mission::Return { outbound: true };
                                    }
                                }
                                gate
                            }
                        }
                        None => {
                            let center = here + forward * radius;
                            center + (-forward).rotate(-Num::ratio(9, 10)) * radius
                        }
                    },
                };
                steer(jet, here, goal);
                let climb_step = CRUISE_CLIMB * DT;
                jet.altitude += (jet.ceiling - jet.altitude).clamp(-climb_step, climb_step);
            }
            Phase::Landing { from, height } => match home {
                Some((slot, _)) => {
                    let length = from.xz().distance(slot.xz()).max(Num::ONE);
                    let left = pos.xz().distance(slot.xz());
                    let done = Num::ONE - (left / length).clamp(Num::ZERO, Num::ONE);
                    jet.speed = (jet.cruise_speed * (Num::ONE - done)).max(TOUCHDOWN_SPEED);
                    jet.altitude = height * (Num::ONE - done);
                    let want = yaw_of(slot.xz() - pos.xz());
                    jet.yaw = jet.yaw.toward(want, jet.turn_rate * Num::TWO * DT);
                    jet.bank *= Num::ONE - bank_step;
                    let step = jet.speed * DT;
                    if left <= step {
                        tf.pos = slot;
                        jet.phase = Phase::Parked;
                        jet.mission = Mission::Idle(None);
                        jet.speed = Num::ZERO;
                        jet.altitude = Num::ZERO;
                        atk.0 = None;
                        entity.remove::<(Flying, ForcedTarget)>().insert(HoldFire);
                    } else {
                        // Glide straight down the approach line onto the place.
                        let next = pos.xz() + (slot.xz() - pos.xz()) * (step / left);
                        tf.pos = next.extend_xz(Num::ZERO);
                    }
                }
                // The airfield went while landing: climb away.
                None => {
                    jet.phase = Phase::Airborne;
                    jet.mission = Mission::Idle(Some(pos));
                }
            },
        }

        if matches!(jet.phase, Phase::TakingOff | Phase::Airborne) {
            let next = (pos.xz() + heading(jet.yaw) * (jet.speed * DT)).clamp(Vec2n::splat(-flight_bound), Vec2n::splat(flight_bound));
            tf.pos = next.extend_xz(Num::ZERO);
        }
        if jet.phase == Phase::Parked {
            if let Some((slot, _)) = home {
                tf.pos = slot;
            }
            atk.0 = None;
        }
        tf.pos.y = data.ground_n(tf.pos.xz()).y + jet.altitude;
        // Nose up while climbing or gliding.
        let pitch = match jet.phase {
            Phase::TakingOff => climb,
            Phase::Landing { .. } => -climb * Num::HALF,
            _ => Num::ZERO,
        };
        tf.yaw = jet.yaw;
        tf.pitch = Angle::wrap(pitch);
        tf.roll = Angle::wrap(jet.bank);
        if was != (jet.phase, jet.mission) {
            debug!("{}s: jet {e} at {:?} {:?} {:?} ammo {:?}", tick.secs(), tf.pos, jet.phase, jet.mission, ammo.as_deref().map(|a| a.shots));
        }
        speed.0 = jet.speed;
        if let Some(flying) = flying.as_deref_mut() {
            flying.altitude = jet.altitude;
        }
    }
}

/// Turns toward `goal` at the turn rate and banks into the turn.
fn steer(jet: &mut Jet, pos: Vec2n, goal: Vec2n) {
    let to = goal - pos;
    if to.length_squared() < Num::ratio(1, 10_000) {
        return;
    }
    let max_step = jet.turn_rate * DT;
    let next = jet.yaw.toward(yaw_of(to), max_step);
    // A turn rate too small to resolve per tick never turns, nor banks.
    let turning = if max_step > Num::ZERO { next.diff(jet.yaw) / max_step } else { Num::ZERO };
    jet.yaw = next;
    let want_bank = turning.clamp(-Num::ONE, Num::ONE) * jet.max_bank;
    jet.bank += (want_bank - jet.bank) * (BANK_RATE * DT).min(Num::ONE);
}

/// A destroyed plane's parking place is free for a new one.
fn free_places(mut airfields: Query<&mut Airfield>, jets: Query<(), (With<Jet>, Without<Dying>)>) {
    for mut airfield in &mut airfields {
        for slot in &mut airfield.slots {
            if slot.occupant.is_some_and(|e| !jets.contains(e)) {
                slot.occupant = None;
            }
        }
    }
}

/// Parked planes die with an airfield whose places say so (`KillOccupierOnProducerDeath`).
fn scrap_parked_with_airfield(airfields: Query<&Airfield, Added<Dying>>, mut jets: Query<(&Jet, &mut Health)>) {
    for airfield in &airfields {
        for slot in airfield.slots.iter().filter(|s| s.kill_occupant) {
            if let Some(occupant) = slot.occupant
                && let Ok((jet, mut health)) = jets.get_mut(occupant)
                && jet.phase == Phase::Parked
            {
                health.hp = Num::ZERO;
            }
        }
    }
}

/// Firing cone for drive-by weapons.
pub fn drive_by_arc() -> FireArc {
    FireArc { cos_half: radians(DRIVE_BY_ARC_DEG).cos() }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn slot(types: &[&str]) -> ExclusiveSlot {
        ExclusiveSlot {
            spawn_point: [14.0, 0.0, 0.0].into(),
            types: types.iter().map(|t| (*t).to_owned()).collect(),
            kill_occupier_on_producer_death: true,
        }
    }

    const BOMBER: &str = "eu_airbomber";
    const FIGHTER: &str = "au_airfighter";

    #[test]
    fn planes_need_a_free_parking_place_each_including_queued_ones() {
        // The EU airfield: two places, both for the bomber.
        let mut field = Airfield::new(&[slot(&[BOMBER]), slot(&[BOMBER])], None);
        assert!(field.has_room(BOMBER, &[]));
        assert!(field.has_room(BOMBER, &[BOMBER.into()]));
        assert!(!field.has_room(BOMBER, &[BOMBER.into(), BOMBER.into()]), "both places spoken for");
        assert!(!field.has_room(FIGHTER, &[]), "no place takes it");
        assert!(field.has_room(BOMBER, &["eu_heavyrockethelo".into(), "eu_heavyrockethelo".into()]), "helicopters need no place");
        field.slots[0].occupant = Some(Entity::PLACEHOLDER);
        assert_eq!(field.free_slot(BOMBER), Some(1));
        assert!(!field.has_room(BOMBER, &[BOMBER.into()]));
        field.slots[1].occupant = Some(Entity::PLACEHOLDER);
        assert_eq!(field.free_slot(BOMBER), None);
    }

    #[test]
    fn mixed_places_take_either_type() {
        // The APA airfield: two places, each for the bomber or the fighter.
        let field = Airfield::new(&[slot(&["au_airbomber", FIGHTER]), slot(&["au_airbomber", FIGHTER])], None);
        assert!(field.has_room(FIGHTER, &["au_airbomber".into()]));
        assert!(!field.has_room("au_airbomber", &[FIGHTER.into(), FIGHTER.into()]));
    }

    #[test]
    fn parked_planes_face_the_natural_rally_point() {
        let v3 = |x, y, z| Vec3n::new(n(x), n(y), n(z));
        let pose = Pose::at(v3(100.0, 5.0, 0.0)).with_yaw(Angle(Num::FRAC_PI_2));
        let field = Airfield::new(&[slot(&[BOMBER])], None);
        let (at, outward) = field.pose(&pose, 0);
        let outward = outward.extend_xz(Num::ZERO);
        // +X rotated a quarter turn about +Y points along -Z.
        assert!(at.abs_diff_eq(v3(100.0, 5.0, -14.0), n(1e-4)), "{at:?}");
        assert!(outward.abs_diff_eq(-Vec3n::Z, n(1e-5)), "without a rally point: out through the place, {outward:?}");
        // es_airfield's natural rally point lies on the diagonal between its places.
        let rally = v3(14.2, 0.0, -14.0);
        let field = Airfield::new(&[slot(&[BOMBER])], Some(rally));
        let (_, outward) = field.pose(&Pose::default(), 0);
        let outward = outward.extend_xz(Num::ZERO);
        assert!(outward.abs_diff_eq(rally.normalize_or_zero(), n(1e-5)), "{outward:?}");
    }

    #[test]
    fn turns_take_the_short_way_and_respect_the_turn_rate() {
        let turn_toward = |yaw: Num, want: Num, max| Angle::wrap(yaw).toward(Angle::wrap(want), n(max)).0;
        assert!(turn_toward(Num::ZERO, n(0.5), 0.1).abs_diff_eq(n(0.1), n(1e-6)));
        assert!(turn_toward(Num::ZERO, n(-0.05), 0.1).abs_diff_eq(n(-0.05), n(1e-6)));
        // From just left of south to just right of it crosses ±π, not zero (π + 0.05 is -π + 0.05).
        let next = turn_toward(Num::PI - n(0.05), -Num::PI + n(0.05), 0.2);
        assert!(next.abs_diff_eq(-Num::PI + n(0.05), n(1e-5)), "{next:?}");
        let v = |x, y| Vec2n::new(n(x), n(y));
        assert!(heading(yaw_of(v(0.6, -0.8))).abs_diff_eq(v(0.6, -0.8), n(1e-6)));
        assert!(heading(Angle::ZERO).abs_diff_eq(-Vec2n::Y, n(1e-6)), "yaw 0 faces -Z");
    }

    #[test]
    fn a_point_inside_the_turn_circle_counts_as_overshot() {
        let v = |x, y| Vec2n::new(n(x), n(y));
        let forward = v(0.0, -1.0);
        let r = Num::int(30);
        assert!(!overshot(forward, v(10.0, -40.0), r), "ahead: fly at it");
        assert!(overshot(forward, v(40.0, 10.0), r), "abeam-behind and within two radii: unreachable by turning");
        assert!(!overshot(forward, v(0.0, 200.0), r), "far behind: turn around for it");
    }

    #[test]
    fn attack_runs_overfly_extend_and_turn_back() {
        let v = |x, y| Vec2n::new(n(x), n(y));
        let forward = v(0.0, -1.0);
        let extend = Num::int(75);
        assert!(!run_extending(false, forward, v(0.0, -200.0), extend), "inbound while the target is ahead");
        assert!(!run_extending(false, forward, v(0.0, -10.0), extend), "still ahead when close");
        assert!(run_extending(false, forward, v(0.0, 5.0), extend), "passed over: extend");
        assert!(run_extending(true, forward, v(0.0, 60.0), extend), "keep going until far enough");
        assert!(!run_extending(true, forward, v(0.0, 80.0), extend), "far enough: turn in again");
        assert!(!run_extending(false, forward, v(0.0, 300.0), extend), "a target far behind is turned toward");
    }

    #[test]
    // The data's TurnRate is 3.14 as stored, not π.
    #[allow(clippy::approx_constant)]
    fn the_data_drives_flight() {
        // eu_airbomber: MovementRate 96, TurnRate 3.14, AirCeiling 26, AccelerationType_Fast 192,
        // MaxBankAngle 30.
        let mut movement = Movement {
            speed: 96.0,
            turn_rate: 3.14,
            turn_in_place_threshold_deg: 180.0,
            acceleration: "Fast".into(),
            acceleration_factor: 192.0,
            radius: 4.0,
            locomotion: "Wheeled".into(),
            crusher: "NoCrushing".into(),
            air_ceiling: 26.0,
            pathfinding_type: None,
        };
        let jet = Jet::from_data(Some(&movement), Some(Num::int(30)));
        assert_eq!((jet.cruise_speed, jet.ceiling, jet.acceleration), (Num::int(96), Num::int(26), Some(Num::int(192))));
        assert!(jet.turn_radius().abs_diff_eq(Num::int(96) / n(3.14), n(1e-4)));
        assert!(jet.max_bank.abs_diff_eq(Num::PI / Num::int(6), n(1e-6)));
        // au_airfighter: AccelerationType_Instant, factor 0.
        movement.acceleration = "Instant".into();
        movement.acceleration_factor = 0.0;
        assert_eq!(Jet::from_data(Some(&movement), Some(Num::int(30))).acceleration, None, "instant");
    }

    fn bomber() -> Jet {
        let mut jet = Jet::from_data(None, Some(Num::int(30)));
        jet.acceleration = Some(Num::int(192));
        jet.cruise_speed = Num::int(96);
        jet.turn_rate = Num::int(3);
        jet
    }

    #[test]
    fn planes_speed_up_to_cruise_at_their_acceleration() {
        let mut jet = bomber();
        jet.speed = jet.accelerated();
        assert_eq!(jet.speed, Num::int(192) * DT, "192 m/s² for a tick");
        jet.speed = Num::int(90);
        assert_eq!(jet.accelerated(), Num::int(96), "no faster than cruise");
        jet.acceleration = None;
        jet.speed = Num::ZERO;
        assert_eq!(jet.accelerated(), Num::int(96), "instant");
    }

    #[test]
    fn planes_bank_into_their_turns() {
        // Facing -Z, the goal off to the left (-X): a full-rate left turn.
        let mut jet = bomber();
        steer(&mut jet, Vec2n::ZERO, Vec2n::new(-Num::int(100), Num::ZERO));
        assert_eq!(jet.yaw.0, jet.turn_rate * DT, "turned left by a tick of the turn rate");
        assert_eq!(jet.bank, jet.max_bank * BANK_RATE * DT, "rolling left toward the full bank");
        for _ in 0..60 {
            steer(&mut jet, Vec2n::ZERO, Vec2n::new(-Num::int(100), Num::ZERO));
        }
        assert!(jet.bank.abs() < Num::ratio(1, 100), "level again once facing the goal: {:?}", jet.bank);
        // A goal to the right banks the other way.
        let mut jet = bomber();
        steer(&mut jet, Vec2n::ZERO, Vec2n::new(Num::int(100), Num::ZERO));
        assert!(jet.bank < Num::ZERO);
    }
}

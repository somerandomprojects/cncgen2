//! Garrisons and transports (`RtsGarrisonComponentData`): infantry walk into a friendly bunker or
//! tower, or into an APC, battle bus or air transport, vanish inside and, where the data allows,
//! shoot out of the structure's windows (`RtsGarrisonFireComponentData` fire points, each with a
//! field of view) with their own weapons plus the garrison's `RangeBonus`, like Generals'
//! `GarrisonContain`, which moves each occupant to the free fire point nearest its target.
//!
//! Units get in and out at the container's door: its door joint, else the data's
//! `GarrisonPoint`. The door has a hatch, like Generals' `OpenContain`/`TransportContain`: the
//! container's own door clips open and close it (the APC's `GarA`/`GarA2`/`GarB`, the air
//! transports' ramp `Opening`/`Open`), infantry play their trench clips (`TrnchINa`,
//! `TrnchOUTa`) on the threshold, and passengers leave one at a time. Air transports land to
//! take passengers on or let them off, as Generals' Chinook does: the data has no rappel clips or
//! ropes, and the transports' `Opening` clip settles the hull onto the ground as the ramp drops.
//! Occupants leave on an [`Evacuate`] order and, with `DieWithGarrison`, die with the container.

use bevy::prelude::*;

use crate::lookup::LookupMap;
use crate::num::{Num, Vec2n, Vec3n};
use crate::pose::{Basis, Pose, yaw_facing};

use super::animation::{Ant, ClipTimes, Dying, WorkClip};
use super::construction::UnderConstruction;
use super::orders::{Evacuate, Order, OrderKind};
use super::players::Players;
use super::units::{AttackTarget, FireArc, Flying, Health, HoldFire, MoveTarget, PlayerId, RangeBonus, Speed, Structure, Unit};
use super::{DT, GameData, Nav, Step, ticks};
use crate::blueprint::{FirePoint, GarrisonDef, UnitDef, UnitKind};

/// Slack on top of the data's `GarrisonPointError`: units stop at the edge of obstacle cells,
/// which is up to a nav cell out from a structure's footprint.
const ENTRY_SLACK: Num = Num::int(3);
/// Ticks between passengers leaving (half a second), as Generals' `TransportContain` spaces exits
/// with `ExitDelay`; this game's data has no such field.
const EXIT_SPACING: u64 = crate::TICK_HZ as u64 / 2;
/// How far out of the door the door point sits, beyond the model's bounds.
const DOOR_CLEARANCE: Num = Num::ONE;
/// Where passengers gather after leaving a container whose `RallyDistance` is shorter.
const MIN_RALLY: Num = Num::int(6);
/// How close to the door units on their way in must be for the hatch to open (and a helicopter
/// to set down) for them.
const APPROACH: Num = Num::int(30);
/// Below this altitude a helicopter counts as landed.
const LANDED: Num = Num::ratio(3, 10);

/// The container's door clips, by name ending: opening, held open, closing.
const HATCH_OPENING: &[&str] = &["_gara", "_opening"];
const HATCH_OPEN: &[&str] = &["_gara2", "_open"];
const HATCH_CLOSING: &[&str] = &["_garb"];
/// Infantry stepping in and out (the EU rifleman's trench clips).
const STEP_IN: &[&str] = &["_trnchina"];
const STEP_OUT: &[&str] = &["_trnchouta"];

/// The door's state, stepped by [`Hatch::step`]; times are ticks.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub enum Hatch {
    #[default]
    Closed,
    Opening {
        until: u64,
    },
    /// Open; the next passenger may leave at `next_exit`.
    Open {
        next_exit: u64,
    },
    Closing {
        until: u64,
    },
}

/// Ticks the door takes to open and close (its clips' lengths, zero without clips) and between
/// passengers leaving.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct HatchTimes {
    pub open: u64,
    pub close: u64,
    pub spacing: u64,
}

impl Hatch {
    /// Advances the door to `now`. It opens while `wanted` (someone waits to get in or out) once
    /// the container is `ready` (stopped, landed), lets one of the `leaving` passengers out each
    /// `spacing` while ready, and closes once nobody wants it. Returns whether a passenger leaves
    /// now.
    pub fn step(&mut self, now: u64, times: HatchTimes, wanted: bool, ready: bool, leaving: bool) -> bool {
        let mut release = false;
        // Zero-length phases pass straight through within one step.
        for _ in 0..4 {
            let next = match *self {
                Hatch::Closed if wanted && ready => Hatch::Opening { until: now + times.open },
                Hatch::Opening { until } if now >= until => Hatch::Open { next_exit: until },
                Hatch::Open { next_exit } if leaving && ready && now >= next_exit && !release => {
                    release = true;
                    Hatch::Open { next_exit: now + times.spacing }
                }
                Hatch::Open { next_exit } if !wanted && now >= next_exit => Hatch::Closing { until: now + times.close },
                Hatch::Closing { until } if now >= until => Hatch::Closed,
                same => same,
            };
            if next == *self {
                break;
            }
            *self = next;
        }
        release
    }

    pub fn is_open(&self) -> bool {
        matches!(self, Hatch::Open { .. })
    }

    #[cfg(test)]
    pub fn name(&self) -> &'static str {
        match self {
            Hatch::Closed => "closed",
            Hatch::Opening { .. } => "opening",
            Hatch::Open { .. } => "open",
            Hatch::Closing { .. } => "closing",
        }
    }
}

/// A structure or vehicle units can get into.
#[derive(Component, Debug, Clone)]
pub struct Garrison {
    pub def: GarrisonDef,
    /// Occupants (those still stepping in included) in the order they got in, and the room
    /// each takes.
    pub occupants: Vec<(Entity, u32)>,
    /// Where units get in and out, relative to the container, on the ground.
    pub door: Vec3n,
    /// The fire points, in the simulation's numbers.
    pub windows: Vec<Window>,
    pub hatch: Hatch,
    /// Told to let everyone out.
    pub unloading: bool,
    /// Passengers out so far in this unload, to spread them where they gather.
    pub exits: u32,
}

/// A fire point: where an occupant stands and the way it looks out, relative to the container,
/// and the cosine of half its field of view.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Window {
    pub position: Vec3n,
    pub forward: Vec3n,
    pub cos_half: Num,
}

impl Window {
    fn new(point: &FirePoint) -> Window {
        Window {
            position: Vec3n::from_vec3(point.position),
            forward: Vec3n::from_vec3(point.forward),
            cos_half: (Num::from_f32(point.field_of_view_deg) * Num::PI / Num::int(360)).cos(),
        }
    }

    /// Whether a target in direction `dir` (structure space, horizontal, unit length) is in view.
    fn sees(&self, dir: Vec2n) -> bool {
        self.forward.xz().dot(dir) >= self.cos_half
    }
}

impl Garrison {
    pub fn new(def: &GarrisonDef, door: Vec3n) -> Self {
        Garrison {
            def: def.clone(),
            occupants: Vec::new(),
            door,
            windows: def.fire_points.iter().map(Window::new).collect(),
            hatch: Hatch::Closed,
            unloading: false,
            exits: 0,
        }
    }

    pub fn room(&self) -> u32 {
        self.def.capacity.saturating_sub(self.occupants.iter().map(|(_, size)| size).sum())
    }

    /// Whether a unit may enter, by blueprint id (or that of a squad it belongs to), category
    /// and whether it is infantry.
    pub fn admits(&self, ids: &[&str], category: Option<&str>, infantry: bool) -> bool {
        let listed = |list: &[String]| ids.iter().any(|id| list.iter().any(|l| l == id));
        if !self.def.enabled || listed(&self.def.excluded_entity_types) {
            return false;
        }
        if !self.def.entity_types.is_empty() {
            return listed(&self.def.entity_types);
        }
        self.def.include_all
            || (self.def.include_infantry && infantry)
            || category.is_some_and(|c| self.def.included_categories.iter().any(|i| i == c))
    }

    /// The fire point an occupant shoots from at a target in direction `to_target` (structure
    /// space, horizontal): the one facing it most squarely among those whose field of view holds
    /// it and that no other occupant uses.
    pub fn fire_point(&self, to_target: Vec2n, taken: &[u32]) -> Option<u32> {
        let dir = to_target.normalize_or_zero();
        (0..).zip(&self.windows).filter(|(i, w)| !taken.contains(i) && w.sees(dir)).max_by_key(|(_, w)| w.forward.xz().dot(dir)).map(|(i, _)| i)
    }

    /// The occupant to let out next: the first one in that is fully inside.
    pub fn next_out(&self, inside: impl Fn(Entity) -> bool) -> Option<Entity> {
        self.occupants.iter().map(|(e, _)| *e).find(|e| inside(*e))
    }
}

/// The door point, relative to the container: out from the model's centre through its door
/// joint (`door`, if the rig has one) to just past the model's bounds, else the data's
/// `GarrisonPoint`, else the front.
pub fn door_point(door: Option<Vec3n>, point: Vec3n, min: Vec3n, max: Vec3n) -> Vec3n {
    let Some(dir) = door.or(Some(point).filter(|p| p.xz() != Vec2n::ZERO)).and_then(|d| d.with_y(Num::ZERO).try_normalize()) else {
        return Vec3n::new(Num::ZERO, Num::ZERO, min.z - DOOR_CLEARANCE);
    };
    // Where the ray from the centre leaves the bounds; a component this small never does first.
    let tiny = Num::ratio(1, 10_000);
    let exit = |d: Num, lo: Num, hi: Num| {
        if d > tiny {
            hi / d
        } else if d < -tiny {
            lo / d
        } else {
            Num::MAX
        }
    };
    let edge = exit(dir.x, min.x, max.x).min(exit(dir.z, min.z, max.z)).max(Num::ZERO);
    let along = door.or(Some(point)).map_or(Num::ZERO, |d| d.with_y(Num::ZERO).length());
    dir * (edge.max(along) + DOOR_CLEARANCE)
}

/// Room a unit takes in a garrison (`RtsGarrisonableComponentData.Size`).
#[derive(Component, Debug, Clone, Copy)]
pub struct Garrisonable(pub u32);

/// Walking to a garrison to enter it.
#[derive(Component, Debug, Clone, Copy)]
pub struct Entering(pub Entity);

/// On the threshold, stepping in; inside at tick `until`.
#[derive(Component, Debug, Clone, Copy)]
pub struct Boarding {
    pub container: Entity,
    pub until: u64,
}

/// Just out of the door, stepping clear; heads for `then` at tick `until`.
#[derive(Component, Debug, Clone, Copy)]
pub struct Disembarking {
    pub until: u64,
    pub then: Vec3n,
}

/// Inside a garrison, at fire point `point` if it has one.
#[derive(Component, Debug, Clone, Copy)]
pub struct Garrisoned {
    pub building: Entity,
    pub point: Option<u32>,
}

/// A helicopter held on the ground to take passengers on or let them off.
#[derive(Component, Debug, Clone, Copy)]
pub struct Touchdown;

pub fn plugin(app: &mut App) {
    app.add_systems(FixedUpdate, (start_entering.after(super::orders::apply_moves), evacuate).in_set(Step::Input)).add_systems(
        FixedUpdate,
        // After movement, which would otherwise zero the speed of units walking up to a door.
        (approach, board, operate, step_out, upkeep, man_fire_points).chain().in_set(Step::Movement).after(super::movement::fly),
    );
}

fn def<'a>(data: &'a GameData, unit: &Unit) -> Option<&'a UnitDef> {
    data.catalog.unit(&unit.def)
}

/// Ids a unit answers to in garrison type lists: its own and those of squads it belongs to.
pub fn type_ids<'a>(data: &'a GameData, def: &'a UnitDef) -> Vec<&'a str> {
    let mut ids = vec![def.id.as_str()];
    ids.extend(data.catalog.units.values().filter(|s| s.squad.iter().any(|m| m.unit == def.id)).map(|s| s.id.as_str()));
    ids
}

/// Whether `unit` can enter `garrison` right now.
pub fn can_enter(data: &GameData, garrison: &Garrison, unit: &Unit, size: u32) -> bool {
    let Some(def) = data.catalog.unit(&unit.def) else { return false };
    !garrison.unloading
        && garrison.room() >= size
        && garrison.admits(&type_ids(data, def), def.category.as_deref(), matches!(def.kind, UnitKind::Infantry | UnitKind::Squad))
}

/// A point relative to a container, in the world.
fn container_point(pose: &Pose, local: Vec3n) -> Vec3n {
    pose.pos + Basis::of(pose).apply(local)
}

/// The door point in the world, on reachable ground.
fn door_at(data: &GameData, nav: &Nav, tf: &Pose, garrison: &Garrison) -> Vec3n {
    let p = container_point(tf, garrison.door);
    let spot = super::units::nearest_passable(nav, p.xz(), Num::ONE);
    data.ground_n(spot)
}

fn start_entering(
    mut commands: Commands,
    mut orders: MessageReader<Order>,
    data: Res<GameData>,
    nav: Res<Nav>,
    units: Query<(), (With<Garrisonable>, Without<Garrisoned>, Without<Boarding>)>,
    garrisons: Query<(&Pose, &Garrison)>,
) {
    for order in orders.read() {
        let OrderKind::Enter(container) = order.kind else { continue };
        let (Ok(()), Ok((ctf, garrison))) = (units.get(order.unit), garrisons.get(container)) else { continue };
        commands.entity(order.unit).insert((Entering(container), MoveTarget(Some(door_at(&data, &nav, ctf, garrison)))));
    }
}

/// Units on their way in walk to the door, following it if the container moves, and wait there
/// for the hatch; at an open hatch they step in, taking their room at once.
#[allow(clippy::type_complexity)]
fn approach(
    mut commands: Commands,
    tick: Res<super::SimTick>,
    data: Res<GameData>,
    nav: Res<Nav>,
    ant: Res<Ant>,
    mut clips: ResMut<ClipTimes>,
    mut units: Query<(Entity, &crate::SimId, &mut Pose, &mut Speed, &Unit, &PlayerId, &Garrisonable, &Entering, &MoveTarget)>,
    mut garrisons: Query<(&Pose, &PlayerId, &mut Garrison, Option<&Flying>, Has<Structure>), (Without<UnderConstruction>, Without<Entering>)>,
    players: Res<Players>,
) {
    for (e, _, mut tf, mut speed, unit, team, size, entering, mv) in units.iter_mut().sort::<&crate::SimId>() {
        let Ok((ctf, cteam, mut garrison, flying, structure)) = garrisons.get_mut(entering.0) else {
            commands.entity(e).remove::<Entering>();
            continue;
        };
        if !players.allied(*team, *cteam) || !can_enter(&data, &garrison, unit, size.0) {
            commands.entity(e).remove::<Entering>().insert(MoveTarget(None));
            continue;
        }
        let door = door_at(&data, &nav, ctf, &garrison);
        let to_door = door.xz() - tf.pos.xz();
        let distance = to_door.length();
        // Close enough to step in, and where path following gives out (it stops short of goals,
        // and of a structure's obstacle cells).
        let at_door = unit.radius + Num::from_f32(garrison.def.point_error);
        let path_ends = at_door + nav.cell() * Num::ratio(3, 2) + if structure { ENTRY_SLACK } else { Num::ZERO };
        if distance > path_ends {
            if mv.0.is_none_or(|p| p.xz().distance(door.xz()) > Num::TWO) {
                commands.entity(e).insert(MoveTarget(Some(door)));
            }
            continue;
        }
        if mv.0.is_some() {
            commands.entity(e).insert(MoveTarget(None));
        }
        // The last metres straight up to the door.
        if distance > at_door {
            let dir = to_door / distance;
            tf.yaw = tf.yaw.toward(yaw_facing(dir), unit.turn_rate * DT);
            let walk = unit.speed * Num::ratio(3, 5);
            speed.0 = walk;
            tf.pos = data.ground_n(tf.pos.xz() + dir * (walk * DT).min(distance));
            continue;
        }
        // At the door: wait for the hatch (and for a helicopter to set down).
        let landed = flying.is_none_or(|f| f.altitude < LANDED);
        if !garrison.hatch.is_open() || !landed {
            continue;
        }
        garrison.occupants.push((e, size.0));
        let step_in = clips.ending(&ant, def(&data, unit), STEP_IN).map_or(0, ticks);
        let inward = (ctf.pos.xz() - tf.pos.xz()).normalize_or(tf.forward_xz());
        let mut boarder = commands.entity(e);
        boarder.remove::<Entering>().insert((
            Boarding { container: entering.0, until: tick.0 + step_in },
            MoveTarget(None),
            AttackTarget(None),
            HoldFire,
            Pose::at(tf.pos).with_yaw(yaw_facing(inward)),
            Speed::default(),
        ));
        if step_in > 0 {
            boarder.insert(WorkClip::once(STEP_IN));
        }
    }
}

/// Units done stepping in go inside.
fn board(mut commands: Commands, tick: Res<super::SimTick>, units: Query<(Entity, &Boarding)>, garrisons: Query<(&Garrison, Has<Structure>)>) {
    for (e, boarding) in &units {
        if tick.0 < boarding.until {
            continue;
        }
        let Ok((garrison, structure)) = garrisons.get(boarding.container) else { continue };
        debug!("{e} gets into {}: {}/{}", boarding.container, garrison.def.capacity - garrison.room(), garrison.def.capacity);
        let mut occupant = commands.entity(e);
        occupant
            .remove::<(Boarding, WorkClip)>()
            .insert((Garrisoned { building: boarding.container, point: None }, RangeBonus(Num::from_f32(garrison.def.range_bonus))));
        // Vehicle passengers ride along without shooting unless the data lets them.
        if garrison.def.can_attack && (structure || !garrison.def.fire_points.is_empty()) {
            occupant.remove::<HoldFire>();
        }
    }
}

/// Runs each container's hatch: it opens for units waiting to get in or out once the container
/// is still (a helicopter sets down for it), plays the door clips and lets passengers out one by
/// one; a helicopter lifts off again when the door has closed.
#[allow(clippy::type_complexity)]
fn operate(
    mut commands: Commands,
    tick: Res<super::SimTick>,
    data: Res<GameData>,
    nav: Res<Nav>,
    ant: Res<Ant>,
    mut clips: ResMut<ClipTimes>,
    mut garrisons: Query<
        (Entity, &crate::SimId, &Pose, &Unit, &mut Garrison, Option<&Speed>, Option<&Flying>, &MoveTarget, Option<&WorkClip>, Has<Touchdown>),
        Without<Dying>,
    >,
    entering: Query<(&Entering, &Pose)>,
    inside: Query<&Unit, With<Garrisoned>>,
) {
    let now = tick.0;
    // Lookup-only: read per container with `any`, which no order changes.
    let mut coming: LookupMap<Entity, Vec<Vec2n>> = LookupMap::new();
    for (entering, tf) in &entering {
        coming.get_or_insert_with(entering.0, Vec::new).push(tf.pos.xz());
    }
    for (e, _, tf, unit, mut garrison, speed, flying, mv, work, touchdown) in garrisons.iter_mut().sort::<&crate::SimId>() {
        let unit_def = def(&data, unit);
        let times = HatchTimes {
            open: clips.ending(&ant, unit_def, HATCH_OPENING).map_or(0, ticks),
            close: clips.ending(&ant, unit_def, HATCH_CLOSING).map_or(0, ticks),
            spacing: EXIT_SPACING,
        };
        let has_inside = garrison.occupants.iter().any(|(o, _)| inside.contains(*o));
        if garrison.unloading && !has_inside && garrison.occupants.is_empty() {
            garrison.unloading = false;
        }
        let door_xz = container_point(tf, garrison.door).xz();
        let near = coming.get(&e).is_some_and(|list| list.iter().any(|p| p.distance(door_xz) < APPROACH));
        let boarders = near || garrison.occupants.iter().any(|(o, _)| !inside.contains(*o));
        let wanted = boarders || (garrison.unloading && has_inside);
        // Helicopters set down while someone waits to get in or out, if not sent elsewhere.
        if flying.is_some() {
            let hold = (garrison.unloading && has_inside) || (boarders && mv.0.is_none()) || !matches!(garrison.hatch, Hatch::Closed);
            match (hold, touchdown) {
                (true, false) => {
                    commands.entity(e).insert(Touchdown);
                }
                (false, true) => {
                    commands.entity(e).remove::<Touchdown>();
                }
                _ => {}
            }
        }
        let still = speed.is_none_or(|s| s.0.abs() < Num::HALF) && flying.is_none_or(|f| f.altitude < LANDED);
        let ready = still && (mv.0.is_none() || !garrison.unloading);
        let leaving = garrison.unloading && has_inside;
        if garrison.step_hatch(now, times, wanted, ready, leaving) {
            let Some(passenger) = garrison.next_out(|o| inside.contains(o)) else { continue };
            let radius = inside.get(passenger).map_or(Num::ONE, |u| u.radius);
            let index = garrison.exits;
            garrison.exits += 1;
            garrison.occupants.retain(|(o, _)| *o != passenger);
            let step_out = inside.get(passenger).ok().and_then(|u| clips.ending(&ant, def(&data, u), STEP_OUT)).map(ticks);
            let rally = Num::from_f32(garrison.def.rally_distance).max(MIN_RALLY) + radius;
            let door = door_at(&data, &nav, tf, &garrison);
            release(&mut commands, &data, &nav, passenger, tf, door, rally, radius, index, now, step_out);
        }
        // The door clips follow the hatch.
        let want = match garrison.hatch {
            Hatch::Opening { .. } if times.open > 0 => Some(WorkClip::once(HATCH_OPENING)),
            Hatch::Open { .. } if clips.ending(&ant, unit_def, HATCH_OPEN).is_some() => Some(WorkClip::looping(HATCH_OPEN)),
            Hatch::Closing { .. } if times.close > 0 => Some(WorkClip::once(HATCH_CLOSING)),
            _ => None,
        };
        let door_clip = |w: &WorkClip| [HATCH_OPENING, HATCH_OPEN, HATCH_CLOSING].contains(&w.suffixes);
        match (want, work) {
            (Some(want), Some(current)) if *current == want => {}
            (Some(want), _) => {
                commands.entity(e).insert(want);
            }
            (None, Some(current)) if door_clip(current) => {
                commands.entity(e).remove::<WorkClip>();
            }
            _ => {}
        }
    }
}

impl Garrison {
    fn step_hatch(&mut self, now: u64, times: HatchTimes, wanted: bool, ready: bool, leaving: bool) -> bool {
        if matches!(self.hatch, Hatch::Closed) && wanted && ready {
            self.exits = 0;
        }
        self.hatch.step(now, times, wanted, ready, leaving)
    }
}

/// Where the `index`th passenger out of a door at `door` gathers, `rally` out from it: rows of
/// five side by side, with room between them so nobody walks into someone already standing there.
fn gathering(door: Vec2n, out: Vec2n, rally: Num, radius: Num, index: u32) -> Vec2n {
    let spacing = Num::TWO * radius + Num::TWO;
    let (column, row) = (Num::from_int(i64::from(index % 5) - 2), Num::from_int(i64::from(index / 5)));
    let lateral = column * spacing + row * spacing * Num::HALF;
    door + out * (rally + row * spacing) + out.perp() * lateral
}

/// Puts a passenger on the door point facing out; it steps clear (playing its exit clip, if it
/// has one) and then walks to where the passengers gather, spread side by side.
#[allow(clippy::too_many_arguments)]
fn release(
    commands: &mut Commands,
    data: &GameData,
    nav: &Nav,
    e: Entity,
    ctf: &Pose,
    door: Vec3n,
    rally: Num,
    radius: Num,
    index: u32,
    tick: u64,
    step_out: Option<u64>,
) {
    let out = (door.xz() - ctf.pos.xz()).normalize_or(ctf.forward_xz());
    let gather = gathering(door.xz(), out, rally, radius, index);
    let spot = super::units::nearest_passable(nav, gather, Num::ONE);
    let then = data.ground_n(spot);
    let mut unit = commands.entity(e);
    unit.remove::<(Garrisoned, RangeBonus, FireArc, HoldFire)>().insert((
        Pose::at(door).with_yaw(yaw_facing(out)),
        Disembarking { until: tick + step_out.unwrap_or(0), then },
        MoveTarget(None),
        super::units::Teleported(tick),
    ));
    if step_out.is_some() {
        unit.insert(WorkClip::once(STEP_OUT));
    }
}

/// Passengers done stepping out walk clear of the door.
fn step_out(mut commands: Commands, tick: Res<super::SimTick>, units: Query<(Entity, &Disembarking)>) {
    for (e, out) in &units {
        if tick.0 >= out.until {
            commands.entity(e).remove::<(Disembarking, WorkClip)>().insert(MoveTarget(Some(out.then)));
        }
    }
}

/// Puts each occupant at the window it shoots from, facing out of it; without windows they ride
/// at the container's centre.
fn man_fire_points(
    mut commands: Commands,
    garrisons: Query<(&Pose, &Garrison), Without<Garrisoned>>,
    mut occupants: Query<(Entity, &crate::SimId, &mut Pose, &mut Garrisoned, &AttackTarget)>,
    targets: Query<&Pose, Without<Garrisoned>>,
) {
    // Lookup-only: filled and read per container in `SimId` order.
    let mut taken: LookupMap<Entity, Vec<u32>> = LookupMap::new();
    let mut moved: Vec<(Entity, Option<u32>)> = Vec::new();
    // First in, first to pick a window.
    for (e, _, _, g, atk) in occupants.iter().sort::<&crate::SimId>() {
        let Ok((btf, garrison)) = garrisons.get(g.building) else { continue };
        let used = taken.get_or_insert_with(g.building, Vec::new);
        // Keep the current window while it still covers the target.
        let to_target = atk.0.and_then(|t| targets.get(t).ok()).map(|t| Basis::of(btf).inverse().apply(t.pos - btf.pos).xz());
        let keep = g.point.filter(|p| !used.contains(p) && to_target.is_none_or(|d| garrison.windows[*p as usize].sees(d.normalize_or_zero())));
        let point = keep.or_else(|| match to_target {
            Some(d) => garrison.fire_point(d, used),
            None => (0..garrison.windows.len() as u32).find(|i| !used.contains(i)),
        });
        if let Some(p) = point {
            used.push(p);
        }
        moved.push((e, point));
    }
    for (e, point) in moved {
        let Ok((_, _, mut tf, mut g, _)) = occupants.get_mut(e) else { continue };
        let Ok((btf, garrison)) = garrisons.get(g.building) else { continue };
        g.point = point;
        match point.map(|p| &garrison.windows[p as usize]) {
            Some(window) => {
                let out = Basis::of(btf).apply(window.forward).xz().normalize_or(btf.forward_xz());
                *tf = Pose::at(container_point(btf, window.position)).with_yaw(yaw_facing(out));
                commands.entity(e).insert(FireArc { cos_half: window.cos_half });
            }
            // No free window toward the target: wait inside.
            None => {
                *tf = Pose { pos: btf.pos + Vec3n::Y, ..*btf };
                commands.entity(e).insert(FireArc { cos_half: Num::TWO });
            }
        }
    }
}

/// Containers told to empty: they stop where they are and let everyone out through the door.
fn evacuate(mut commands: Commands, mut requests: MessageReader<Evacuate>, mut garrisons: Query<(&mut Garrison, &mut MoveTarget)>) {
    for Evacuate(container) in requests.read() {
        let Ok((mut garrison, mut mv)) = garrisons.get_mut(*container) else { continue };
        if garrison.occupants.is_empty() {
            continue;
        }
        garrison.unloading = true;
        mv.0 = None;
        commands.entity(*container).remove::<super::movement::Route>();
    }
}

/// Drops occupants that died or walked off mid-step; when the container falls its occupants die
/// with it or get out, and those on the threshold stay outside.
#[allow(clippy::type_complexity)]
fn upkeep(
    mut commands: Commands,
    data: Res<GameData>,
    nav: Res<Nav>,
    tick: Res<super::SimTick>,
    mut garrisons: Query<(Entity, &crate::SimId, &Pose, &mut Garrison, Has<Dying>)>,
    mut health: ParamSet<(
        Query<(Entity, &Health), With<Garrison>>,
        Query<(Entity, &Unit, &mut Health, Option<&Garrisoned>, Option<&Boarding>), Without<Dying>>,
    )>,
) {
    // Fallen this frame: a destroyed container may be gone before it is seen dying.
    let fallen: Vec<Entity> = health.p0().iter().filter(|(_, h)| h.hp <= Num::ZERO).map(|(e, _)| e).collect();
    let mut occupants = health.p1();
    for (e, _, ctf, mut garrison, dying) in garrisons.iter_mut().sort::<&crate::SimId>() {
        garrison
            .occupants
            .retain(|(o, _)| occupants.get(*o).is_ok_and(|(.., g, b)| g.is_some_and(|g| g.building == e) || b.is_some_and(|b| b.container == e)));
        if !(dying || fallen.contains(&e)) || garrison.occupants.is_empty() {
            continue;
        }
        let list = std::mem::take(&mut garrison.occupants);
        let door = door_at(&data, &nav, ctf, &garrison);
        for (i, (o, _)) in list.into_iter().enumerate() {
            let Ok((_, unit, mut health, garrisoned, _)) = occupants.get_mut(o) else { continue };
            if garrisoned.is_none() {
                commands.entity(o).remove::<(Boarding, WorkClip, HoldFire)>();
            } else if garrison.def.die_with_garrison {
                health.hp = Num::ZERO;
            } else {
                let rally = Num::from_f32(garrison.def.rally_distance).max(MIN_RALLY) + unit.radius;
                release(&mut commands, &data, &nav, o, ctf, door, rally, unit.radius, i as u32, tick.0, None);
            }
        }
    }
    // Inside something that no longer exists.
    for (_, _, mut health, garrisoned, _) in &mut occupants {
        if garrisoned.is_some_and(|g| !garrisons.contains(g.building)) {
            health.hp = Num::ZERO;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::num::n;

    fn point(forward: Vec3n) -> FirePoint {
        FirePoint { position: (forward * n(3.6)).to_vec3(), forward: forward.to_vec3(), field_of_view_deg: 120.0 }
    }

    /// es_bunker: capacity 3, infantry only, range bonus 8, windows facing the four sides with a
    /// 120° field of view each.
    fn bunker() -> Garrison {
        Garrison::new(
            &GarrisonDef {
                enabled: true,
                capacity: 3,
                can_attack: true,
                die_with_garrison: true,
                rally_distance: 6.0,
                point_error: 1.0,
                point: Default::default(),
                include_all: false,
                include_infantry: true,
                included_categories: Vec::new(),
                entity_types: Vec::new(),
                excluded_entity_types: Vec::new(),
                range_bonus: 8.0,
                fire_points: vec![point(-Vec3n::Z), point(Vec3n::X), point(Vec3n::Z), point(-Vec3n::X)],
            },
            Vec3n::Z * Num::int(5),
        )
    }

    /// eu_airtransport: capacity 6, takes anything (`IncludeAll`), no windows.
    fn air_transport() -> Garrison {
        let mut g = bunker();
        g.def.capacity = 6;
        g.def.include_all = true;
        g.def.can_attack = false;
        g.def.fire_points.clear();
        g
    }

    #[test]
    fn capacity_counts_the_room_each_occupant_takes() {
        let mut g = bunker();
        assert_eq!(g.room(), 3);
        g.occupants.push((Entity::PLACEHOLDER, 1));
        g.occupants.push((Entity::PLACEHOLDER, 2));
        assert_eq!(g.room(), 0);
        // eu_airtransport (6) carries an APC (Size 2) and a medium cannon tank (Size 3), then
        // has room for one rifleman (Size 1).
        let mut air = air_transport();
        air.occupants.push((Entity::PLACEHOLDER, 2));
        air.occupants.push((Entity::PLACEHOLDER, 3));
        assert_eq!(air.room(), 1);
        assert!(air.admits(&["eu_mediumcannontank"], Some("MediumArmorVehicle"), false));
    }

    #[test]
    fn type_lists_decide_who_gets_in() {
        let g = bunker();
        assert!(g.admits(&["eu_riflesoldier01"], Some("Infantry"), true));
        assert!(!g.admits(&["eu_mediumcannontank"], Some("MediumArmorVehicle"), false), "infantry only");
        // gs_guardtower lists the squads allowed in; members answer to their squad's id.
        let mut tower = bunker();
        tower.def.entity_types = vec!["gu_rebelsoldiersquad".into()];
        assert!(tower.admits(&["gu_rebelsoldier01", "gu_rebelsoldiersquad"], Some("Infantry"), true));
        assert!(!tower.admits(&["gu_rocketsoldier01", "gu_rocketsoldiersquad"], Some("Infantry"), true));
        let mut picky = bunker();
        picky.def.excluded_entity_types = vec!["eu_commando".into()];
        assert!(!picky.admits(&["eu_commando"], Some("Infantry"), true));
        picky.def.include_infantry = false;
        picky.def.included_categories = vec!["LightArmorVehicle".into()];
        assert!(picky.admits(&["eu_lightreconvehicle"], Some("LightArmorVehicle"), false));
        // eu_harvester's container is switched off (`Enabled=false`) though it would take anyone.
        let mut off = air_transport();
        off.def.enabled = false;
        assert!(!off.admits(&["eu_riflesoldier01"], Some("Infantry"), true));
    }

    #[test]
    fn occupants_shoot_from_a_free_window_that_sees_the_target() {
        let g = bunker();
        // Target off to the -Z side, well toward +X.
        let to = Vec2n::new(n(0.7), -Num::ONE);
        assert_eq!(g.fire_point(to, &[]), Some(0), "the window facing it most squarely");
        assert_eq!(g.fire_point(to, &[0]), Some(1), "next best window still has it in its 120° view");
        assert_eq!(g.fire_point(to, &[0, 1]), None, "the other windows can't see it");
        assert_eq!(g.fire_point(Vec2n::new(-Num::ONE, Num::ZERO), &[]), Some(3));
    }

    /// The tick `tenths` tenths of a second in.
    fn secs(tenths: i64) -> u64 {
        ticks(Num::ratio(tenths, 10))
    }

    /// The APC's door clips: `GarA` opens in 1.8 s, `GarB` closes in 1.8 s.
    fn apc() -> HatchTimes {
        HatchTimes { open: secs(18), close: secs(18), spacing: EXIT_SPACING }
    }

    /// Steps the hatch tick by tick from `from` to `to` whole seconds, returning the ticks
    /// passengers left on.
    fn run(hatch: &mut Hatch, from: i64, to: i64, times: HatchTimes, ready: impl Fn(Num) -> bool, mut inside: usize) -> Vec<u64> {
        let mut out = Vec::new();
        for tick in secs(from * 10)..=secs(to * 10) {
            let t = Num::from_int(tick as i64) / Num::from_int(crate::TICK_HZ.into());
            if hatch.step(tick, times, inside > 0, ready(t), inside > 0) {
                out.push(tick);
                inside -= 1;
            }
        }
        out
    }

    #[test]
    fn passengers_leave_one_by_one_once_the_door_is_open() {
        let mut hatch = Hatch::Closed;
        let out = run(&mut hatch, 0, 10, apc(), |_| true, 3);
        assert_eq!(out, [secs(18), secs(23), secs(28)], "first at the end of the door clip, then every ExitDelay");
        assert_eq!(hatch, Hatch::Closed, "closed again after the last one, with its own clip");

        // A structure has no door clips: the first one is out at once.
        let mut hatch = Hatch::Closed;
        let bunker = HatchTimes { open: 0, close: 0, spacing: EXIT_SPACING };
        assert_eq!(run(&mut hatch, 0, 5, bunker, |_| true, 3), [secs(0), secs(5), secs(10)]);
    }

    #[test]
    fn nobody_leaves_until_the_transport_has_stopped() {
        // A helicopter still coming down until t = 3; its ramp (`Opening`, 5.33 s) only drops then.
        let air = HatchTimes { open: secs(53), close: 0, spacing: EXIT_SPACING };
        let mut hatch = Hatch::Closed;
        let out = run(&mut hatch, 0, 12, air, |t| t >= Num::int(3), 2);
        assert_eq!(out, [secs(83), secs(88)]);
        // Taking off again mid-unload holds the rest inside.
        let mut hatch = Hatch::Closed;
        let out = run(&mut hatch, 0, 12, apc(), |t| t < Num::TWO, 3);
        assert_eq!(out, [secs(18)]);
    }

    #[test]
    fn the_hatch_opens_for_boarders_and_closes_behind_them() {
        let mut hatch = Hatch::Closed;
        assert!(!hatch.step(0, apc(), true, true, false));
        assert_eq!(hatch.name(), "opening");
        hatch.step(secs(18), apc(), true, true, false);
        assert!(hatch.is_open(), "open once the clip has played");
        hatch.step(secs(30), apc(), true, true, false);
        assert!(hatch.is_open(), "held open while someone still waits");
        hatch.step(secs(31), apc(), false, true, false);
        assert_eq!(hatch.name(), "closing");
        hatch.step(secs(49), apc(), false, true, false);
        assert_eq!(hatch, Hatch::Closed);
    }

    #[test]
    fn the_door_point_is_just_outside_the_door() {
        // eu_apc: door joint at the back (z 3.53), hull bounds to z 3.6.
        let v = |x, y, z| Vec3n::new(n(x), n(y), n(z));
        let tol = n(1e-3);
        let (min, max) = (v(-1.7, 0.0, -3.6), v(1.7, 3.0, 3.6));
        let p = door_point(Some(v(0.0, 0.0, 3.53)), v(0.0, 0.0, 4.0), min, max);
        assert!(p.distance(v(0.0, 0.0, 4.6)) < tol, "{p:?}");
        // gu_battlebus has no door joint: its GarrisonPoint, 6.5 m behind, past the bounds.
        let p = door_point(None, v(0.0, 0.0, 6.5), min, max);
        assert!(p.distance(v(0.0, 0.0, 7.5)) < tol, "{p:?}");
        // A bunker door near the centre is pushed out to the walls.
        let p = door_point(Some(v(-2.0, 0.0, 2.0)), Vec3n::ZERO, v(-6.0, -6.0, -6.0), v(6.0, 6.0, 6.0));
        assert!(p.length().abs_diff_eq(Num::int(6) * Num::TWO.sqrt() + DOOR_CLEARANCE, tol), "{p:?}");
        // Neither: out of the front.
        assert_eq!(door_point(None, Vec3n::ZERO, min, max).to_vec3(), v(0.0, 0.0, -4.6).to_vec3());
    }

    #[test]
    fn the_first_one_in_is_the_first_one_out() {
        let mut g = air_transport();
        let (a, b, c) = (Entity::from_raw_u32(1).unwrap(), Entity::from_raw_u32(2).unwrap(), Entity::from_raw_u32(3).unwrap());
        g.occupants = vec![(a, 1), (b, 1), (c, 1)];
        assert_eq!(g.next_out(|_| true), Some(a));
        assert_eq!(g.next_out(|e| e != a), Some(b), "still stepping in");
    }

    #[test]
    fn passengers_gather_in_rows_of_five_beyond_the_door() {
        // Out of a door at the origin facing -Z, 6 m on, each 0.5 m across: 3 m apart.
        let at = |index| gathering(Vec2n::ZERO, Vec2n::new(Num::ZERO, -Num::ONE), Num::int(6), Num::HALF, index).to_vec2();
        let v = |x, y| Vec2n::new(n(x), n(y)).to_vec2();
        assert_eq!((0..5).map(at).collect::<Vec<_>>(), [-6.0, -3.0, 0.0, 3.0, 6.0].map(|x| v(x, -6.0)), "side by side, centred");
        assert_eq!(at(5), v(-4.5, -9.0), "the next row a space further out, half a space over");
    }

    #[test]
    fn a_window_sees_half_its_field_of_view_either_side() {
        // A 120° window facing -Z: 60° to each side.
        let window = Window::new(&point(-Vec3n::Z));
        let off = |deg: i32| {
            let (sin, cos) = (Num::int(deg) * Num::PI / Num::int(180)).sin_cos();
            Vec2n::new(-sin, -cos)
        };
        assert!(window.sees(off(0)) && window.sees(off(59)) && window.sees(off(-59)));
        assert!(!window.sees(off(61)) && !window.sees(off(-61)));
    }
}

//! Resources, from the game's economy components: harvesters gather from the map's resource
//! nodes and unload at their side's collectors (supply centers), queueing for harvest points and
//! the dock like Generals' supply trucks; oil derricks built on oil wells pay a fixed amount every
//! period until the well runs dry.

use std::collections::VecDeque;
use std::ops::Range;

use bevy::prelude::*;

use crate::num::{Num, Vec2n, Vec3n, n};
use crate::pose::{Basis, Pose, yaw_facing};

use super::animation::{Dying, WorkClip};
use super::construction::UnderConstruction;
use super::production::Credits;
use super::units::{Flying, MoveTarget, PlayerId, Speed, Unit};
use super::{DT, GameData, Step};
use crate::blueprint::{Collector, Distributor, Harvester as HarvesterDef};

/// Harvest points (of a node) or docks (of a collector), shared first come, first served: a
/// requester joins the queue and gets an aligned block of `cost` free slots once it is at the head.
/// Like Generals' `DockUpdate` approach positions, later arrivals wait their turn even when a
/// smaller block would fit.
#[derive(Debug, Clone)]
pub struct DockSlots<T> {
    owners: Vec<Option<T>>,
    queue: VecDeque<T>,
}

impl<T: Copy + PartialEq> DockSlots<T> {
    pub fn new(slots: u32) -> Self {
        DockSlots { owners: vec![None; slots.max(1) as usize], queue: VecDeque::new() }
    }

    /// The slots `who` holds, reserving them if it is its turn and a block is free.
    pub fn request(&mut self, who: T, cost: u32) -> Option<Range<u32>> {
        if let Some(held) = self.held(who) {
            return Some(held);
        }
        if !self.queue.contains(&who) {
            self.queue.push_back(who);
        }
        if self.queue.front() != Some(&who) {
            return None;
        }
        let cost = (cost as usize).clamp(1, self.owners.len());
        let start = (0..=self.owners.len() - cost).step_by(cost).find(|&s| self.owners[s..s + cost].iter().all(Option::is_none))?;
        for slot in &mut self.owners[start..start + cost] {
            *slot = Some(who);
        }
        self.queue.pop_front();
        Some(start as u32..(start + cost) as u32)
    }

    pub fn held(&self, who: T) -> Option<Range<u32>> {
        let first = self.owners.iter().position(|o| *o == Some(who))?;
        let len = self.owners[first..].iter().take_while(|o| **o == Some(who)).count();
        Some(first as u32..(first + len) as u32)
    }

    /// Frees `who`'s slots and its place in the queue.
    pub fn release(&mut self, who: T) {
        for slot in &mut self.owners {
            if *slot == Some(who) {
                *slot = None;
            }
        }
        self.queue.retain(|q| *q != who);
    }

    /// Place in the waiting line, 0 being next.
    pub fn waiting(&self, who: T) -> Option<u32> {
        self.queue.iter().position(|q| *q == who).map(|i| i as u32)
    }

    /// Drops holders and waiters that no longer exist.
    pub fn retain(&mut self, alive: impl Fn(T) -> bool) {
        for slot in &mut self.owners {
            if slot.is_some_and(|o| !alive(o)) {
                *slot = None;
            }
        }
        self.queue.retain(|q| alive(*q));
    }
}

/// A timed transfer of `amount` resources: an engage delay, then a steady rate, then a disengage
/// delay (the harvester component's `*EngageTime`, `*RPS`, `*DisengageTime`).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Transfer {
    engage: Num,
    rate: Num,
    disengage: Num,
    amount: Num,
    elapsed: Num,
    moved: Num,
}

impl Transfer {
    pub fn new(engage: Num, rate: Num, disengage: Num, amount: Num) -> Self {
        Transfer {
            engage: engage.max(Num::ZERO),
            rate,
            disengage: disengage.max(Num::ZERO),
            amount: amount.max(Num::ZERO),
            elapsed: Num::ZERO,
            moved: Num::ZERO,
        }
    }

    pub fn gather(h: &HarvesterDef, amount: Num) -> Self {
        Transfer::new(n(h.harvest_engage), n(h.harvest_rate), n(h.harvest_disengage), amount)
    }

    pub fn deposit(h: &HarvesterDef, amount: Num) -> Self {
        Transfer::new(n(h.deposit_engage), n(h.deposit_rate), n(h.deposit_disengage), amount)
    }

    fn flow_time(&self) -> Num {
        // A rate under a thousandth a second is no flow: dividing by it would overflow.
        if self.rate > Num::ratio(1, 1000) { self.amount / self.rate } else { Num::ZERO }
    }

    /// Seconds from start to finish.
    pub fn duration(&self) -> Num {
        self.engage + self.flow_time() + self.disengage
    }

    /// Advances by `dt`, returning how much moved in that time.
    pub fn advance(&mut self, dt: Num) -> Num {
        self.elapsed += dt;
        let flow = self.flow_time();
        let flowing = (self.elapsed - self.engage).clamp(Num::ZERO, flow);
        // All of it once the flow is over, exactly: `amount * flow / flow` can miss by a bit.
        let total = if self.elapsed >= self.engage + flow {
            self.amount
        } else if flow > Num::ZERO {
            self.amount.mul_div(flowing, flow)
        } else {
            Num::ZERO
        };
        let step = total.min(self.amount) - self.moved;
        self.moved += step;
        step
    }

    /// Ends the flow early (the source ran dry); the disengage still plays out.
    pub fn cut(&mut self) {
        self.amount = self.moved;
        self.elapsed = self.elapsed.max(self.engage);
    }

    pub fn moved(&self) -> Num {
        self.moved
    }

    /// The whole credits an unloading pays for what has moved so far: rounded down while it
    /// flows, so no credit is paid before all of it has arrived; to the nearest (halves up) once
    /// it is done, so a load a hair under a whole number pays that number.
    pub fn credits(&self) -> i64 {
        if self.done() { self.moved.round_int() } else { self.moved.floor_int() }
    }

    pub fn done(&self) -> bool {
        self.elapsed >= self.duration()
    }
}

/// An oil derrick's payments: `amount` every `period` seconds until `remaining` is used up.
#[derive(Debug, Clone, PartialEq)]
pub struct Payout {
    pub period: Num,
    pub amount: i64,
    pub remaining: i64,
    timer: Num,
}

impl Payout {
    pub fn new(d: &Distributor, supply: i64) -> Self {
        Payout { period: n(d.period).max(Num::ratio(1, 100)), amount: d.amount, remaining: supply.min(d.max_resources).max(0), timer: Num::ZERO }
    }

    /// Advances by `dt`, returning what is paid in that time.
    pub fn tick(&mut self, dt: Num) -> i64 {
        self.timer += dt;
        let mut paid = 0;
        while self.timer >= self.period && self.remaining > 0 {
            self.timer -= self.period;
            let pay = self.amount.min(self.remaining);
            self.remaining -= pay;
            paid += pay;
        }
        paid
    }

    pub fn exhausted(&self) -> bool {
        self.remaining <= 0
    }
}

/// A map resource node (resource center) with its harvest points in world space.
#[derive(Component)]
#[require(crate::command::SimId)]
pub struct ResourceNode {
    /// Blueprint id.
    pub def: String,
    pub resource: String,
    pub remaining: Num,
    /// `MaxResources`: what it starts with.
    pub max: Num,
    pub points: Vec<Vec3n>,
    pub slots: DockSlots<Entity>,
    pub wait: Vec3n,
    pub wait_distance: Num,
}

impl ResourceNode {
    /// Where a harvester holding `range` works: the middle of its harvest points.
    fn dock_point(&self, range: &Range<u32>) -> Vec3n {
        let (start, end) = (range.start as usize, range.end as usize);
        let pts = &self.points[start.min(self.points.len())..end.min(self.points.len())];
        if pts.is_empty() { self.wait } else { pts.iter().copied().sum::<Vec3n>() / Num::from_int(pts.len() as i64) }
    }

    /// Footprint radius for picking: the farthest harvest point.
    pub fn radius(&self, center: Vec3n) -> Num {
        self.points.iter().map(|p| p.xz().distance(center.xz())).fold(Num::int(10), Num::max)
    }
}

/// A map oil well; one derrick at a time may be built on it.
#[derive(Component)]
#[require(crate::command::SimId)]
pub struct OilWell {
    pub oil: i64,
    pub derrick: Option<Entity>,
}

/// A finished collector of a side, where harvesters unload.
#[derive(Component)]
pub struct Depot {
    pub spec: Collector,
    pub slots: DockSlots<Entity>,
}

/// A finished oil derrick paying its owner.
#[derive(Component)]
pub struct Derrick {
    pub well: Option<Entity>,
    pub payout: Payout,
}

/// A derrick under construction on `0`.
#[derive(Component)]
pub struct OnWell(pub Entity);

#[derive(Debug, Clone, PartialEq)]
pub enum HarvestState {
    /// Looking for a node to work.
    Idle,
    /// Ordered elsewhere by the player; waits for a harvest order.
    Stopped,
    /// Heading for a node's harvest points, queueing at its wait point while they're taken.
    ToNode(Entity),
    Gathering {
        node: Entity,
        transfer: Transfer,
    },
    /// Heading for a collector's dock, queueing at its wait point while it's taken.
    ToDepot(Entity),
    Unloading {
        depot: Entity,
        transfer: Transfer,
        credited: i64,
    },
}

/// A unit that harvests, from its blueprint's harvester component.
#[derive(Component)]
pub struct Harvester {
    pub spec: HarvesterDef,
    /// Resources carried.
    pub load: Num,
    pub state: HarvestState,
    /// The node it last worked, which it returns to.
    pub node: Option<Entity>,
    /// The collector it was ordered to use; otherwise it unloads at the nearest.
    pub depot: Option<Entity>,
}

/// A request to send a harvester to work a node, or (`None`) to stop harvesting; or, with a
/// `depot`, to unload what it carries there and use that collector from then on.
#[derive(Message)]
pub struct HarvestOrder {
    pub harvester: Entity,
    pub node: Option<Entity>,
    pub depot: Option<Entity>,
}

/// Distance at which a harvester stops pathing and makes its final straight approach, m.
const FINAL_APPROACH: Num = Num::int(30);
/// Close enough to a dock or harvest point to work it, m.
const AT_DOCK: Num = Num::ratio(5, 2);

pub fn plugin(app: &mut App) {
    app.add_message::<HarvestOrder>()
        .add_message::<Income>()
        .add_systems(Startup, spawn_map_resources)
        .add_systems(FixedUpdate, (assign_roles, orders, harvest, pay_derricks).chain().in_set(Step::Combat));
}

/// Money came in for `player` at `at`: an unloaded harvester, a derrick's payment.
#[derive(Message, Clone, Copy, Debug)]
pub struct Income {
    pub player: PlayerId,
    pub at: Vec3n,
    pub amount: i64,
}

/// Where in its depletion clip a node with `remaining` of `max` resources stands, seconds: the
/// clip's start when full, its end when empty.
pub fn depletion_clip_time(remaining: Num, max: Num, duration: Num) -> Num {
    if max <= Num::ZERO {
        return duration;
    }
    (Num::ONE - remaining / max).clamp(Num::ZERO, Num::ONE) * duration
}

/// Resource nodes and oil wells the map's design layer places.
fn spawn_map_resources(mut commands: Commands, data: Res<GameData>) {
    for landmark in &data.level.landmarks {
        let Some(def) = data.catalog.unit(&landmark.blueprint) else { continue };
        let turned = Pose::from_transform(&Transform::from_rotation(landmark.rotation));
        let pose = Pose { pos: data.ground_n(Vec3n::from_vec3(landmark.position).xz()), ..turned };
        let on_ground = |local| data.ground_n((pose.pos + Basis::of(&pose).apply(Vec3n::from_vec3(local))).xz());
        if let Some(h) = &def.harvestable {
            let points: Vec<Vec3n> = h.harvest_points.iter().map(|p| on_ground(*p)).collect();
            commands.spawn((
                pose,
                pose.to_transform(Transform::IDENTITY.scale),
                ResourceNode {
                    def: def.id.clone(),
                    resource: h.resource.clone(),
                    remaining: Num::from_int(h.max_resources),
                    max: Num::from_int(h.max_resources),
                    slots: DockSlots::new(points.len() as u32),
                    points,
                    wait: on_ground(h.wait_point),
                    wait_distance: n(h.wait_distance).max(Num::int(4)),
                },
            ));
        }
        if let Some(oil) = def.oil_supply {
            commands.spawn((pose, pose.to_transform(Transform::IDENTITY.scale), OilWell { oil, derrick: None }));
        }
    }
}

/// Gives finished units their economy role from their blueprint.
fn assign_roles(
    mut commands: Commands,
    data: Res<GameData>,
    new_units: Query<(Entity, &Unit, &Pose), (Added<Unit>, Without<UnderConstruction>)>,
    mut finished: RemovedComponents<UnderConstruction>,
    units: Query<(&Unit, &Pose, Option<&OnWell>), Without<Dying>>,
    mut wells: Query<(Entity, &Pose, &mut OilWell), Without<Unit>>,
) {
    let mut set_up = |e: Entity, unit: &Unit, at: Vec3n, on_well: Option<&OnWell>, commands: &mut Commands| {
        let Some(def) = data.catalog.unit(&unit.def) else { return };
        if let Some(h) = &def.harvester {
            commands.entity(e).insert(Harvester { spec: h.clone(), load: Num::ZERO, state: HarvestState::Idle, node: None, depot: None });
        }
        if let Some(c) = &def.collector {
            commands.entity(e).insert(Depot { spec: c.clone(), slots: DockSlots::new(1) });
        }
        if let Some(d) = &def.distributor {
            // The well it was founded on, else a free one right under it.
            let well = on_well
                .map(|w| w.0)
                .or_else(|| wells.iter().find(|(_, tf, w)| w.derrick.is_none() && tf.pos.xz().distance(at.xz()) < Num::int(3)).map(|(w, ..)| w));
            let supply = well.and_then(|w| wells.get(w).ok()).map_or(d.max_resources, |(_, _, w)| w.oil);
            if let Some((_, _, mut w)) = well.and_then(|w| wells.get_mut(w).ok()) {
                w.derrick = Some(e);
            }
            debug!("derrick {e} on well {well:?} pumps {supply}");
            commands.entity(e).insert(Derrick { well, payout: Payout::new(d, supply) });
        }
    };
    for (e, unit, tf) in &new_units {
        set_up(e, unit, tf.pos, None, &mut commands);
    }
    for e in finished.read() {
        if let Ok((unit, tf, on_well)) = units.get(e) {
            set_up(e, unit, tf.pos, on_well, &mut commands);
        }
    }
}

/// Player orders: work a node, or stop.
fn orders(
    mut requests: MessageReader<HarvestOrder>,
    mut harvesters: Query<&mut Harvester>,
    mut nodes: Query<&mut ResourceNode>,
    mut depots: Query<&mut Depot>,
) {
    for req in requests.read() {
        let Ok(mut h) = harvesters.get_mut(req.harvester) else { continue };
        for mut node in &mut nodes {
            node.slots.release(req.harvester);
        }
        for mut depot in &mut depots {
            depot.slots.release(req.harvester);
        }
        // Generals' supply truck ordered onto a dock: it unloads there now, even a partial load,
        // then goes back to the node it last worked.
        if let Some(depot) = req.depot.filter(|d| depots.contains(*d)) {
            h.depot = Some(depot);
            h.state = if h.load > Num::ZERO { HarvestState::ToDepot(depot) } else { HarvestState::Idle };
            continue;
        }
        h.state = match req.node.filter(|n| nodes.contains(*n)) {
            Some(node) => {
                h.node = Some(node);
                HarvestState::ToNode(node)
            }
            None => HarvestState::Stopped,
        };
    }
}

/// Turns toward `target` and drives straight at it (inside structure footprints, where the path
/// planner won't go), reporting its speed to the animation. Returns whether it's there.
fn approach(tf: &mut Pose, speed: &mut Speed, unit: &Unit, target: Vec3n, data: &GameData, flying: bool) -> bool {
    let to = (target - tf.pos).xz();
    let distance = to.length();
    if distance <= AT_DOCK {
        speed.0 = Num::ZERO;
        return true;
    }
    let dir = to / distance;
    tf.yaw = tf.yaw.toward(yaw_facing(dir), unit.turn_rate * DT);
    let step = (unit.speed * Num::ratio(3, 5) * DT).min(distance);
    speed.0 = step / DT;
    let next = tf.pos.xz() + dir * step;
    tf.pos = if flying { next.extend_xz(tf.pos.y) } else { data.ground_n(next) };
    false
}

fn face(tf: &mut Pose, toward: Vec3n, rate: Num) {
    if let Some(dir) = (toward - tf.pos).xz().try_normalize() {
        tf.yaw = tf.yaw.toward(yaw_facing(dir), rate);
    }
}

/// Where the `index`th waiter lines up beside a wait point: `index` spacings to the right of the
/// line from `from` to the wait point.
fn queue_spot(wait: Vec3n, from: Vec3n, spacing: Num, index: u32) -> Vec3n {
    let along = (wait - from).xz().normalize_or(Vec2n::Y);
    let aside = Vec2n::new(-along.y, along.x) * (spacing * Num::from_int(index.into()));
    wait + aside.extend_xz(Num::ZERO)
}

/// Whether a move goal is already within a metre of `spot`, so it needn't be set again.
fn goal_near(goal: &MoveTarget, spot: Vec3n) -> bool {
    goal.0.is_some_and(|g| g.xz().distance(spot.xz()) <= Num::ONE)
}

/// The harvesting loop: node → gather → collector → unload → back.
#[allow(clippy::too_many_arguments)]
fn harvest(
    mut commands: Commands,
    data: Res<GameData>,
    mut credits: ResMut<Credits>,
    mut harvesters: Query<
        (Entity, &mut Harvester, &mut Pose, &mut MoveTarget, &Unit, &PlayerId, Has<Flying>, Has<WorkClip>, &mut Speed),
        Without<Dying>,
    >,
    mut nodes: Query<(Entity, &Pose, &mut ResourceNode), Without<Harvester>>,
    mut depots: Query<(Entity, &Pose, &mut Depot, &PlayerId), (Without<Harvester>, Without<Dying>)>,
    ids: Query<&super::SimId>,
    mut income: MessageWriter<Income>,
) {
    let alive: Vec<Entity> = harvesters.iter().map(|(e, ..)| e).collect();
    for (_, _, mut node) in &mut nodes {
        node.slots.retain(|e| alive.contains(&e));
    }
    for (_, _, mut depot, ..) in &mut depots {
        depot.slots.retain(|e| alive.contains(&e));
    }
    // In spawn order: who queues first at a node or dock is decided here.
    let id = |e: Entity| ids.get(e).map_or(u64::MAX, |i| i.0);
    let mut order: Vec<Entity> = harvesters.iter().map(|(e, ..)| e).collect();
    order.sort_by_key(|e| id(*e));
    for me in order {
        let Ok((me, mut h, mut tf, mut mv, unit, team, flying, has_clip, mut speed)) = harvesters.get_mut(me) else { continue };
        let spec = h.spec.clone();
        let mut clip: Option<WorkClip> = None;
        let state = h.state.clone();
        match state {
            HarvestState::Stopped => {}
            HarvestState::Idle => {
                // Full (or nowhere left to gather): unload; otherwise the node it worked, else the
                // nearest one with resources left to its closest collector.
                let home = depots
                    .iter()
                    .filter(|d| d.3 == team)
                    .min_by(|a, b| a.1.pos.distance_squared(tf.pos).cmp(&b.1.pos.distance_squared(tf.pos)).then(id(a.0).cmp(&id(b.0))))
                    .map(|d| d.1.pos);
                let origin = home.unwrap_or(tf.pos);
                let usable = |n: &ResourceNode| n.remaining > Num::ZERO && n.resource == spec.resource;
                let node = h.node.filter(|n| nodes.get(*n).is_ok_and(|(_, _, node)| usable(node))).or_else(|| {
                    nodes
                        .iter()
                        .filter(|(_, _, n)| usable(n))
                        .min_by(|a, b| a.1.pos.distance_squared(origin).cmp(&b.1.pos.distance_squared(origin)).then(id(a.0).cmp(&id(b.0))))
                        .map(|(e, ..)| e)
                });
                if h.load >= Num::from_int(spec.capacity) || (node.is_none() && h.load > Num::ZERO) {
                    if let Some(depot) = depot_for(&depots, &id, team, &spec.resource, tf.pos, h.depot) {
                        h.state = HarvestState::ToDepot(depot);
                    }
                } else if let Some(node) = node {
                    h.node = Some(node);
                    h.state = HarvestState::ToNode(node);
                }
            }
            HarvestState::ToNode(node_e) => {
                let Ok((_, node_tf, mut node)) = nodes.get_mut(node_e) else {
                    h.state = HarvestState::Idle;
                    continue;
                };
                if node.remaining <= Num::ZERO {
                    node.slots.release(me);
                    h.node = None;
                    h.state = HarvestState::Idle;
                    continue;
                }
                let at = tf.pos.xz();
                let near = at.distance(node.wait.xz()) < node.wait_distance * Num::int(4) + FINAL_APPROACH
                    || at.distance(node_tf.pos.xz()) < node.radius(node_tf.pos) + FINAL_APPROACH;
                let held = if near { node.slots.request(me, u32::try_from(spec.harvest_point_cost.max(1)).unwrap_or(u32::MAX)) } else { None };
                match held {
                    Some(range) => {
                        let dock = node.dock_point(&range);
                        if at.distance(dock.xz()) > FINAL_APPROACH {
                            if !goal_near(&mv, dock) {
                                mv.0 = Some(dock);
                            }
                        } else {
                            mv.0 = None;
                            if approach(&mut tf, &mut speed, unit, dock, &data, flying) {
                                let room = (Num::from_int(spec.capacity) - h.load).min(node.remaining).max(Num::ZERO);
                                debug!("{team:?} {me} gathers {room} at {node_e} (points {range:?}, {:.0} left)", node.remaining.to_f32());
                                h.state = HarvestState::Gathering { node: node_e, transfer: Transfer::gather(&spec, room) };
                            }
                        }
                    }
                    None => {
                        let spot = match node.slots.waiting(me) {
                            Some(i) => queue_spot(node.wait, node_tf.pos, node.wait_distance, i),
                            None => node.wait,
                        };
                        if !goal_near(&mv, spot) && at.distance(spot.xz()) > AT_DOCK * Num::TWO {
                            mv.0 = Some(spot);
                        }
                    }
                }
            }
            HarvestState::Gathering { node: node_e, mut transfer } => {
                let Ok((_, node_tf, mut node)) = nodes.get_mut(node_e) else {
                    h.state = HarvestState::Idle;
                    continue;
                };
                face(&mut tf, node_tf.pos, unit.turn_rate * DT);
                let moved = transfer.advance(DT).min(node.remaining);
                node.remaining -= moved;
                h.load += moved;
                if node.remaining <= Num::ZERO {
                    transfer.cut();
                }
                clip = Some(WorkClip::fitted(&["_pica", "_chra"], transfer.duration(), true));
                if transfer.done() {
                    node.slots.release(me);
                    h.state = match depot_for(&depots, &id, team, &spec.resource, tf.pos, h.depot) {
                        Some(depot) => HarvestState::ToDepot(depot),
                        None => HarvestState::Idle,
                    };
                } else {
                    h.state = HarvestState::Gathering { node: node_e, transfer };
                }
            }
            HarvestState::ToDepot(depot_e) => {
                let Ok((_, depot_tf, mut depot, depot_team)) = depots.get_mut(depot_e) else {
                    h.state = HarvestState::Idle;
                    continue;
                };
                if depot_team != team {
                    depot.slots.release(me);
                    h.state = HarvestState::Idle;
                    continue;
                }
                let basis = Basis::of(depot_tf);
                let on_ground = |local| data.ground_n((depot_tf.pos + basis.apply(Vec3n::from_vec3(local))).xz());
                let dock = on_ground(depot.spec.deposit_point);
                let wait = on_ground(depot.spec.wait_point);
                let at = tf.pos.xz();
                let near = at.distance(depot_tf.pos.xz()) < FINAL_APPROACH + Num::int(40);
                let granted = near && depot.slots.request(me, 1).is_some();
                if granted {
                    if at.distance(dock.xz()) > FINAL_APPROACH {
                        if !goal_near(&mv, dock) {
                            mv.0 = Some(dock);
                        }
                    } else {
                        mv.0 = None;
                        if approach(&mut tf, &mut speed, unit, dock, &data, flying) {
                            let load = h.load;
                            h.state = HarvestState::Unloading { depot: depot_e, transfer: Transfer::deposit(&spec, load), credited: 0 };
                        }
                    }
                } else {
                    let spot = match depot.slots.waiting(me) {
                        Some(i) => queue_spot(wait, depot_tf.pos, n(depot.spec.wait_distance).max(Num::int(4)), i),
                        None => wait,
                    };
                    if !goal_near(&mv, spot) && at.distance(spot.xz()) > AT_DOCK * Num::TWO {
                        mv.0 = Some(spot);
                    }
                }
            }
            HarvestState::Unloading { depot: depot_e, mut transfer, mut credited } => {
                let Ok((_, depot_tf, mut depot, ..)) = depots.get_mut(depot_e) else {
                    h.state = HarvestState::Idle;
                    continue;
                };
                face(&mut tf, depot_tf.pos, unit.turn_rate * DT);
                let start = h.load + transfer.moved();
                transfer.advance(DT);
                h.load = (start - transfer.moved()).max(Num::ZERO);
                let due = transfer.credits();
                credits.0[team.index()] += due - credited;
                credited = due;
                clip = Some(WorkClip::fitted(&["_drpa"], transfer.duration(), false));
                if transfer.done() {
                    depot.slots.release(me);
                    if credited > 0 {
                        income.write(Income { player: *team, at: depot_tf.pos + Vec3n::Y * Num::int(12), amount: credited });
                    }
                    debug!("{team:?} {me} unloaded {credited} at {depot_e}");
                    h.load = Num::ZERO;
                    h.state = HarvestState::Idle;
                } else {
                    h.state = HarvestState::Unloading { depot: depot_e, transfer, credited };
                }
            }
        }
        match clip {
            Some(c) => {
                commands.entity(me).insert(c);
            }
            None if has_clip => {
                commands.entity(me).remove::<WorkClip>();
            }
            None => {}
        }
    }
}

/// The collector a harvester unloads at: the one it was ordered to while it stands, else the
/// nearest of its owner's for its resource.
fn depot_for(
    depots: &Query<(Entity, &Pose, &mut Depot, &PlayerId), (Without<Harvester>, Without<Dying>)>,
    id: &impl Fn(Entity) -> u64,
    team: &PlayerId,
    resource: &str,
    from: Vec3n,
    preferred: Option<Entity>,
) -> Option<Entity> {
    let usable = |(_, _, d, t): &(Entity, &Pose, &Depot, &PlayerId)| *t == team && d.spec.resource == resource;
    if let Some(depot) = preferred.filter(|d| depots.get(*d).is_ok_and(|q| usable(&q))) {
        return Some(depot);
    }
    depots
        .iter()
        .filter(usable)
        .min_by(|a, b| a.1.pos.distance_squared(from).cmp(&b.1.pos.distance_squared(from)).then(id(a.0).cmp(&id(b.0))))
        .map(|(e, ..)| e)
}

/// Derricks pay their owner every period, pumping while they do; a dry one plays its exhausted clip.
fn pay_derricks(
    mut commands: Commands,
    mut credits: ResMut<Credits>,
    mut derricks: Query<(Entity, &super::SimId, &mut Derrick, &PlayerId, &Pose, Option<&WorkClip>), (Without<UnderConstruction>, Without<Dying>)>,
    mut wells: Query<&mut OilWell>,
    mut income: MessageWriter<Income>,
) {
    for (e, _, mut derrick, team, tf, clip) in derricks.iter_mut().sort::<&super::SimId>() {
        let paid = derrick.payout.tick(DT);
        if paid > 0 {
            credits.0[team.index()] += paid;
            if let Some(mut well) = derrick.well.and_then(|w| wells.get_mut(w).ok()) {
                well.oil = (well.oil - paid).max(0);
            }
            income.write(Income { player: *team, at: tf.pos + Vec3n::Y * Num::int(14), amount: paid });
        }
        let want = if derrick.payout.exhausted() { WorkClip::once(&["_exhausted"]) } else { WorkClip::looping(&["_looping"]) };
        if clip != Some(&want) {
            commands.entity(e).insert(want);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::blueprint::Harvester as Spec;

    /// The harvester components as the data defines them.
    fn eu() -> Spec {
        Spec {
            resource: "Gold".into(),
            capacity: 190,
            harvest_point_cost: 6,
            harvest_engage: 1.0,
            harvest_rate: 190.0,
            harvest_disengage: 0.0,
            deposit_engage: 1.0,
            deposit_rate: 190.0,
            deposit_disengage: 1.0,
        }
    }

    fn apa() -> Spec {
        Spec { capacity: 120, harvest_point_cost: 3, harvest_rate: 60.0, deposit_engage: 0.0, deposit_rate: 120.0, deposit_disengage: 0.0, ..eu() }
    }

    fn gla() -> Spec {
        Spec { capacity: 110, harvest_point_cost: 1, harvest_rate: 11.0, deposit_rate: 110.0, deposit_disengage: 0.0, ..eu() }
    }

    fn run(mut t: Transfer, dt: Num) -> (Num, Num) {
        let mut time = Num::ZERO;
        let mut total = Num::ZERO;
        while !t.done() {
            total += t.advance(dt);
            time += dt;
        }
        (time, total)
    }

    #[test]
    fn a_resource_centers_crates_sink_with_what_is_taken() {
        // ns_resourcecenter_new: MaxResources 30000; NS_ResourceCenter_Deplete_Full runs 3.02 s
        // from the full pile to the empty one.
        let duration = n(3.0208333);
        let full = Num::int(30000);
        let close = |a: Num, b: Num| (a - b).abs() < Num::ratio(1, 100_000);
        assert_eq!(depletion_clip_time(full, full, duration), Num::ZERO);
        assert_eq!(depletion_clip_time(Num::ZERO, full, duration), duration);
        assert!(close(depletion_clip_time(Num::int(15000), full, duration), duration / Num::TWO));
        assert!(close(depletion_clip_time(Num::int(22500), full, duration), duration / Num::int(4)));
        // Overdrawn or empty data: the depleted end.
        assert_eq!(depletion_clip_time(Num::int(-10), full, duration), duration);
        assert_eq!(depletion_clip_time(Num::ZERO, Num::ZERO, duration), duration);
    }

    #[test]
    fn a_full_load_takes_engage_plus_load_over_rate_plus_disengage() {
        // EU: 1 s engage, 190 at 190/s; APA: 1 s, 120 at 60/s; GLA worker: 1 s, 110 at 11/s.
        assert_eq!(Transfer::gather(&eu(), Num::int(190)).duration(), Num::int(2));
        assert_eq!(Transfer::gather(&apa(), Num::int(120)).duration(), Num::int(3));
        assert_eq!(Transfer::gather(&gla(), Num::int(110)).duration(), Num::int(11));
        // EU unloads with 1 s engage and 1 s disengage around 1 s of flow.
        assert_eq!(Transfer::deposit(&eu(), Num::int(190)).duration(), Num::int(3));
        assert_eq!(Transfer::deposit(&apa(), Num::int(120)).duration(), Num::ONE);
    }

    #[test]
    fn a_transfer_moves_exactly_its_amount_and_nothing_while_engaging() {
        let mut t = Transfer::gather(&gla(), Num::int(110));
        assert_eq!(t.advance(Num::HALF), Num::ZERO);
        assert!((t.advance(Num::ratio(3, 2)) - Num::int(11)).abs() < Num::ratio(1, 10_000));
        let (time, total) = run(Transfer::gather(&apa(), Num::int(120)), Num::ratio(1, 60));
        assert!((total - Num::int(120)).abs() < Num::ratio(1, 1000));
        assert!((time - Num::int(3)).abs() < Num::ratio(2, 100));
    }

    #[test]
    fn a_transfer_ticked_to_its_end_moves_all_of_it_exactly() {
        // Loads that aren't whole (what is left of a node, room left after a cut gather) flowing
        // at 11 a second in ticks of 1/30 s: no tick's share is exact, the total is.
        for k in 1..=60 {
            let amount = Num::ratio(k * 37, 19);
            let (time, total) = run(Transfer::gather(&gla(), amount), DT);
            assert_eq!(total, amount, "{amount:?}");
            let duration = Num::ONE + amount / Num::int(11);
            assert!(time >= duration && time - duration <= DT, "{amount:?}: {time:?}");
        }
    }

    #[test]
    fn an_unloading_pays_whole_credits_as_they_arrive() {
        // EU: 1 s engage, then 190 at 190 a second.
        let mut t = Transfer::deposit(&eu(), Num::int(190));
        t.advance(Num::int(1));
        assert_eq!(t.credits(), 0);
        // 0.01 s of flow is 1.9 credits: only the one that has fully arrived is paid.
        t.advance(Num::ratio(1, 100));
        assert_eq!(t.credits(), 1);
        t.advance(Num::int(5));
        assert_eq!(t.credits(), 190);
        // A load a hair under a whole number pays it once the unloading is done, not before.
        let mut t = Transfer::deposit(&apa(), Num::int(50) - Num::EPSILON);
        t.advance(Num::ratio(1, 10_000));
        assert!(!t.done());
        assert_eq!(t.credits(), 0);
        t.advance(Num::ONE);
        assert!(t.done());
        assert_eq!(t.credits(), 50);
    }

    #[test]
    fn a_billion_credits_unload_in_full() {
        // EU unloads 190 a second: over five million seconds of flow, each step a fraction of it.
        let billion = Num::int(1_000_000_000);
        let mut t = Transfer::deposit(&eu(), billion);
        let part = t.advance(Num::int(1_000_001));
        assert!(part > Num::int(189_000_000) && part < Num::int(191_000_000), "a million seconds at 190: {part:?}");
        t.advance(Num::int(10_000_000));
        assert!(t.done());
        assert_eq!(t.credits(), 1_000_000_000);
    }

    #[test]
    fn a_cut_transfer_stops_flowing_but_still_disengages() {
        let mut t = Transfer::deposit(&eu(), Num::int(190));
        t.advance(Num::ratio(3, 2));
        let moved = t.moved();
        t.cut();
        assert!(!t.done());
        assert_eq!(t.advance(Num::HALF), Num::ZERO);
        t.advance(Num::HALF);
        assert!(t.done());
        assert_eq!(t.moved(), moved);
    }

    #[test]
    fn waiters_line_up_beside_the_wait_point() {
        // Coming from the south (+Z) to a wait point at the origin: they line up along -X.
        let wait = Vec3n::new(Num::ZERO, Num::int(5), Num::ZERO);
        let from = Vec3n::new(Num::ZERO, Num::ZERO, Num::int(20));
        assert_eq!(queue_spot(wait, from, Num::int(4), 0), wait);
        assert_eq!(queue_spot(wait, from, Num::int(4), 2), Vec3n::new(Num::int(8), Num::int(5), Num::ZERO));
    }

    #[test]
    fn harvesters_share_harvest_points_by_their_cost() {
        // A resource center has six harvest points: one EU harvester (cost 6) fills it, two APA
        // harvesters (cost 3) fit side by side, six GLA workers (cost 1) work at once.
        let mut slots = DockSlots::new(6);
        assert_eq!(slots.request(1, 6), Some(0..6));
        assert_eq!(slots.request(2, 6), None);
        slots.release(1);
        assert_eq!(slots.request(2, 6), Some(0..6));

        let mut slots = DockSlots::new(6);
        assert_eq!(slots.request(1, 3), Some(0..3));
        assert_eq!(slots.request(2, 3), Some(3..6));
        assert_eq!(slots.request(3, 3), None);

        let mut slots = DockSlots::new(6);
        for who in 0..6 {
            assert_eq!(slots.request(who, 1), Some(who..who + 1));
        }
        assert_eq!(slots.request(6, 1), None);
    }

    #[test]
    fn waiting_harvesters_dock_in_arrival_order() {
        let mut dock = DockSlots::new(1);
        assert!(dock.request(1, 1).is_some());
        assert!(dock.request(2, 1).is_none());
        assert!(dock.request(3, 1).is_none());
        assert_eq!(dock.waiting(2), Some(0));
        assert_eq!(dock.waiting(3), Some(1));
        dock.release(1);
        // The second in line can't jump the queue.
        assert!(dock.request(3, 1).is_none());
        assert_eq!(dock.request(2, 1), Some(0..1));
        dock.release(2);
        assert_eq!(dock.request(3, 1), Some(0..1));
    }

    #[test]
    fn dead_holders_free_their_slots() {
        let mut dock = DockSlots::new(1);
        dock.request(1, 1);
        dock.request(2, 1);
        dock.retain(|who| who != 1);
        assert_eq!(dock.request(2, 1), Some(0..1));
    }

    #[test]
    fn a_derrick_pays_its_amount_every_period_until_the_well_is_dry() {
        // Oil derricks: DeliveryAmount 5 every DeliveryPeriod 1000 ms, MaxResources 7500.
        let d = Distributor { resource: "Gold".into(), max_resources: 7500, period: 1.0, amount: 5, autostart: false };
        let mut p = Payout::new(&d, 7500);
        assert_eq!(p.tick(Num::HALF), 0);
        assert_eq!(p.tick(Num::HALF), 5);
        assert_eq!(p.tick(Num::int(10)), 50);
        // 7500 lasts 1500 payments.
        let mut total = 55;
        while !p.exhausted() {
            total += p.tick(Num::ONE);
        }
        assert_eq!(total, 7500);
        assert_eq!(p.tick(Num::int(5)), 0);

        // A well with less oil left than the derrick could pump pays only what's left.
        let mut p = Payout::new(&d, 12);
        assert_eq!(p.tick(Num::int(3)), 12);
        assert!(p.exhausted());
    }
}

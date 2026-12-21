//! Everything that changes the game from outside comes in as a [`SimCommand`] queued for a tick:
//! the player's input and HUD, scenario scripts and debug switches. The commands for a tick are
//! applied at its start, in the order they were queued, and nothing else outside the simulation
//! changes its state, so a match is its starting setup plus its command stream: recorded, it
//! replays; sent, another machine can run it.
//!
//! Commands name units by [`SimId`], the simulation's own id for everything it spawns, handed out
//! in spawn order; Bevy's `Entity` values differ between runs (the view spawns its own entities in
//! between) and are never part of a command or of any decision the rules make.

use std::collections::BTreeMap;

use bevy::ecs::lifecycle::HookContext;
use bevy::ecs::world::DeferredWorld;
use bevy::prelude::*;

use crate::pose::Pose;
use serde::{Deserialize, Serialize};

use super::Step;
use super::players::PlayerId;
use crate::lookup::LookupMap;
use crate::num::{Num, Vec2n, Vec3n};

/// The simulation's id of an entity, stable across runs of the same match: handed out in the
/// order the simulation spawns things, from 1. Added (as 0) to anything the simulation spawns;
/// the id is assigned when it is added.
#[derive(Component, Clone, Copy, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[component(on_add = assign_id, on_remove = forget_id)]
pub struct SimId(pub u64);

/// Live entities by [`SimId`], and the next id to hand out.
#[derive(Resource, Default)]
pub struct SimIds {
    next: u64,
    entities: LookupMap<SimId, Entity>,
}

impl SimIds {
    /// A new id for something about to be spawned with it.
    pub fn allocate(&mut self) -> SimId {
        self.next += 1;
        SimId(self.next)
    }

    pub fn entity(&self, id: SimId) -> Option<Entity> {
        self.entities.get(&id).copied()
    }

    /// Ids handed out so far.
    pub fn issued(&self) -> u64 {
        self.next
    }
}

fn assign_id(mut world: DeferredWorld, ctx: HookContext) {
    let Some(current) = world.get::<SimId>(ctx.entity).map(|id| id.0) else { return };
    let Some(mut ids) = world.get_resource_mut::<SimIds>() else { return };
    let id = if current == 0 {
        ids.next += 1;
        ids.next
    } else {
        ids.next = ids.next.max(current);
        current
    };
    ids.entities.insert(SimId(id), ctx.entity);
    if current == 0
        && let Some(mut slot) = world.get_mut::<SimId>(ctx.entity)
    {
        slot.0 = id;
    }
}

fn forget_id(mut world: DeferredWorld, ctx: HookContext) {
    let Some(id) = world.get::<SimId>(ctx.entity).copied() else { return };
    if let Some(mut ids) = world.get_resource_mut::<SimIds>()
        && ids.entities.get(&id) == Some(&ctx.entity)
    {
        ids.entities.remove(&id);
    }
}

/// Who a command comes from. A player may only command what it owns; the host (scenario and mode
/// scripts, debug switches) may do anything, including what no player can (spawn units, set
/// health or credits).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Issuer {
    Player(PlayerId),
    Host,
}

/// A unit's order, as a command names it.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub enum OrderCommand {
    Move(Vec3n),
    Attack(SimId),
    /// Garrison a structure, board a transport, or (for planes) return to an airfield.
    Enter(SimId),
    Repair(SimId),
    /// Go back to work on an unfinished structure.
    Resume(SimId),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum CommandKind {
    /// One unit's order (a right-click's context action).
    Order {
        unit: SimId,
        order: OrderCommand,
    },
    /// Units ordered together to `target`, each keeping its place in the group.
    GroupMove {
        units: Vec<SimId>,
        target: Vec3n,
    },
    /// Send a harvester to a resource node, or (`None`) stop it harvesting.
    Harvest {
        harvester: SimId,
        node: Option<SimId>,
    },
    /// Send a harvester to unload at a collector, and use it from then on.
    Dock {
        harvester: SimId,
        depot: SimId,
    },
    /// Empty a garrison or transport.
    Evacuate {
        container: SimId,
    },
    /// Where a production structure's new units gather.
    SetRally {
        producer: SimId,
        at: Vec3n,
    },
    Enqueue {
        producer: SimId,
        unit: String,
    },
    /// Remove queue entry `index`, refunding it.
    Cancel {
        producer: SimId,
        index: u32,
    },
    Research {
        producer: SimId,
        upgrade: String,
    },
    /// Place `structure` for the cursor at `at` (ground XZ, snapped to the build grid or onto an
    /// oil well as the placement rules do), turned by `quarter_turns` about +Y, and have `builder`
    /// construct it. A placement the rules refuse is rejected (`placement::PlacementRejected`).
    FoundSite {
        builder: SimId,
        structure: String,
        at: Vec2n,
        quarter_turns: i32,
    },
    /// Fire `player`'s power in HUD slot `slot` at `at`.
    FirePower {
        player: PlayerId,
        slot: u32,
        at: Vec3n,
    },
    EnterTunnel {
        unit: SimId,
        tunnel: SimId,
    },
    ExitTunnel {
        unit: SimId,
        tunnel: SimId,
    },
    /// A forward-deploy drop of `squad`.
    Deploy {
        unit: SimId,
        squad: String,
    },
    Surrender {
        player: PlayerId,
    },
    // Host only.
    /// Units take `target` as their attack target and move onto it.
    Target {
        units: Vec<SimId>,
        target: SimId,
    },
    SetHp {
        unit: SimId,
        hp: Num,
    },
    SetCredits {
        player: PlayerId,
        amount: i64,
    },
    /// What the resource node nearest `at` has left.
    SetSupply {
        at: Vec2n,
        amount: Num,
    },
    Remove {
        units: Vec<SimId>,
    },
    /// Experience for units, as if each had made a kill worth `xp`.
    Experience {
        units: Vec<SimId>,
        xp: i64,
    },
    /// Places a unit or finished structure by blueprint (or short) name; a squad places its
    /// members. `clear` moves a structure off obstacles. The first unit placed (a squad's leader)
    /// is reported with `tag` (see [`Spawned`]).
    Spawn {
        player: PlayerId,
        name: String,
        pose: Pose,
        clear: bool,
        tag: u32,
    },
    /// Fills an airfield's free parking places with planes.
    Park {
        airfield: SimId,
    },
    /// Reveals a disc for `player` for `ticks`.
    Reveal {
        player: PlayerId,
        at: Vec3n,
        radius: Num,
        ticks: u64,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SimCommand {
    pub from: Issuer,
    pub kind: CommandKind,
}

impl SimCommand {
    pub fn player(player: PlayerId, kind: CommandKind) -> Self {
        SimCommand { from: Issuer::Player(player), kind }
    }

    pub fn host(kind: CommandKind) -> Self {
        SimCommand { from: Issuer::Host, kind }
    }
}

/// Commands waiting for their tick, and (when recording) every command applied so far.
#[derive(Resource, Default)]
pub struct CommandQueue {
    pending: BTreeMap<u64, Vec<SimCommand>>,
    /// The tick that runs next; commands queued now apply then.
    next_tick: u64,
    pub log: Option<Vec<(u64, SimCommand)>>,
}

impl CommandQueue {
    /// Queues a command for the next tick.
    pub fn push(&mut self, command: SimCommand) {
        let tick = self.next_tick.max(1);
        self.pending.entry(tick).or_default().push(command);
    }

    /// Queues a command for `tick` (or the next one, if that has passed): a replay, or a peer's
    /// command stream with its input delay.
    pub fn schedule(&mut self, tick: u64, command: SimCommand) {
        let tick = tick.max(self.next_tick.max(1));
        self.pending.entry(tick).or_default().push(command);
    }

    /// The tick commands queued now apply on.
    pub fn next_tick(&self) -> u64 {
        self.next_tick.max(1)
    }

    pub fn is_empty(&self) -> bool {
        self.pending.is_empty()
    }

    fn take(&mut self, tick: u64) -> Vec<SimCommand> {
        let mut due = Vec::new();
        while let Some(entry) = self.pending.first_entry().filter(|e| *e.key() <= tick) {
            due.extend(entry.remove());
        }
        due
    }
}

/// A host's `Spawn` ran: the unit it placed, if it could place one.
#[derive(Message, Clone, Copy, Debug)]
pub struct Spawned {
    pub tag: u32,
    pub entity: Option<Entity>,
}

pub fn plugin(app: &mut App) {
    app.init_resource::<SimIds>()
        .init_resource::<CommandQueue>()
        .add_message::<Spawned>()
        .add_systems(FixedUpdate, (apply_commands, expire).chain().in_set(Step::Commands));
}

/// Applies the commands due this tick, in order.
fn apply_commands(world: &mut World) {
    let tick = world.resource::<super::SimTick>().0;
    let mut queue = world.resource_mut::<CommandQueue>();
    queue.next_tick = tick + 1;
    let due = queue.take(tick);
    if let Some(log) = queue.log.as_mut() {
        log.extend(due.iter().map(|c| (tick, c.clone())));
    }
    for command in &due {
        let placed = execute(world, command);
        if let CommandKind::Spawn { tag, .. } = command.kind {
            world.write_message(Spawned { tag, entity: placed });
        }
    }
}

/// Removed once the simulation reaches this tick.
#[derive(Component)]
pub struct Expires(pub u64);

fn expire(mut commands: Commands, tick: Res<super::SimTick>, things: Query<(Entity, &SimId, &Expires)>) {
    for (e, ..) in things.iter().sort::<&SimId>().filter(|(.., x)| tick.0 >= x.0) {
        commands.entity(e).despawn();
    }
}

/// Runs a command: on its tick, or at once for a mode script's setup before the first tick.
/// Returns the entity a `Spawn` placed. Commands naming something gone, or something the issuing
/// player doesn't own, do nothing.
pub fn execute(world: &mut World, command: &SimCommand) -> Option<Entity> {
    use super::orders::{Evacuate, Order, OrderKind};
    let host = command.from == Issuer::Host;
    let entity = |world: &World, id: SimId| world.resource::<SimIds>().entity(id);
    // A thing the issuer may command: anything for the host, its own for a player.
    let mine = |world: &World, id: SimId| {
        let e = entity(world, id)?;
        match command.from {
            Issuer::Host => Some(e),
            Issuer::Player(p) => (world.get::<PlayerId>(e) == Some(&p)).then_some(e),
        }
    };
    let host_only = |what: &str| {
        warn!("command {what} from {:?} ignored: host only", command.from);
    };
    match &command.kind {
        CommandKind::Order { unit, order } => {
            let unit = mine(world, *unit)?;
            let target = |id: SimId| entity(world, id);
            let kind = match *order {
                OrderCommand::Move(p) => OrderKind::Move(p),
                OrderCommand::Attack(t) => OrderKind::Attack(target(t)?),
                OrderCommand::Enter(t) => OrderKind::Enter(target(t)?),
                OrderCommand::Repair(t) => OrderKind::Repair(target(t)?),
                OrderCommand::Resume(t) => OrderKind::Resume(target(t)?),
            };
            world.write_message(Order { unit, kind });
        }
        CommandKind::GroupMove { units, target } => {
            let units: Vec<Entity> = units.iter().filter_map(|u| mine(world, *u)).collect();
            world.write_message(super::movement::GroupMove { units, target: *target });
        }
        CommandKind::Harvest { harvester, node } => {
            let harvester = mine(world, *harvester)?;
            let node = match node {
                Some(n) => Some(entity(world, *n)?),
                None => None,
            };
            world.write_message(super::economy::HarvestOrder { harvester, node, depot: None });
        }
        CommandKind::Dock { harvester, depot } => {
            let (harvester, depot) = (mine(world, *harvester)?, mine(world, *depot)?);
            world.write_message(super::economy::HarvestOrder { harvester, node: None, depot: Some(depot) });
        }
        CommandKind::Evacuate { container } => {
            let container = mine(world, *container)?;
            world.write_message(Evacuate(container));
        }
        CommandKind::SetRally { producer, at } => {
            let producer = mine(world, *producer)?;
            let mut producer = world.get_mut::<super::production::Producer>(producer)?;
            if producer.rally.is_some() {
                producer.rally = Some(*at);
            }
        }
        CommandKind::Enqueue { producer, unit } => {
            let producer = mine(world, *producer)?;
            world.write_message(super::production::Enqueue { producer, unit: unit.clone() });
        }
        CommandKind::Cancel { producer, index } => {
            let producer = mine(world, *producer)?;
            world.write_message(super::production::Cancel { producer, index: *index });
        }
        CommandKind::Research { producer, upgrade } => {
            let producer = mine(world, *producer)?;
            world.write_message(super::upgrades::Research { producer, upgrade: upgrade.clone() });
        }
        CommandKind::FoundSite { builder, structure, at, quarter_turns } => {
            let builder = mine(world, *builder)?;
            let player = *world.get::<PlayerId>(builder)?;
            let (structure, cursor, quarter_turns) = (structure.clone(), *at, *quarter_turns);
            world.write_message(super::construction::PlaceStructure { player, builder, structure, cursor, quarter_turns });
        }
        CommandKind::FirePower { player, slot, at } => {
            if !host && command.from != Issuer::Player(*player) {
                return None;
            }
            let checked = !host;
            if let Err(e) = world.run_system_cached_with(super::powers::fire_command, (*player, *slot, *at, checked)) {
                warn!("power {slot}: {e}");
            }
        }
        CommandKind::EnterTunnel { unit, tunnel } => {
            let (unit, tunnel) = (mine(world, *unit)?, entity(world, *tunnel)?);
            world.write_message(super::tunnels::EnterTunnel { unit, tunnel });
        }
        CommandKind::ExitTunnel { unit, tunnel } => {
            let (unit, tunnel) = (mine(world, *unit)?, entity(world, *tunnel)?);
            world.write_message(super::tunnels::ExitTunnel { unit, tunnel });
        }
        CommandKind::Deploy { unit, squad } => {
            let unit = mine(world, *unit)?;
            world.write_message(super::deploy::Deploy { unit, squad: squad.clone() });
        }
        CommandKind::Surrender { player } => {
            if host || command.from == Issuer::Player(*player) {
                world.write_message(super::outcome::Surrender(*player));
            }
        }
        _ if !host => host_only(&format!("{:?}", std::mem::discriminant(&command.kind))),
        CommandKind::Target { units, target } => {
            let target = entity(world, *target)?;
            let at = world.get::<Pose>(target).map(|t| t.pos);
            for unit in units.iter().filter_map(|u| entity(world, *u)).collect::<Vec<_>>() {
                // Planes fly attack runs; the rest move onto the target with it as their target.
                if world.get::<super::air::Jet>(unit).is_some() {
                    world.write_message(Order { unit, kind: OrderKind::Attack(target) });
                    continue;
                }
                if let Some(mut atk) = world.get_mut::<super::units::AttackTarget>(unit) {
                    atk.0 = Some(target);
                }
                if let (Some(at), Some(mut mv)) = (at, world.get_mut::<super::units::MoveTarget>(unit)) {
                    mv.0 = Some(at);
                }
            }
        }
        CommandKind::SetHp { unit, hp } => {
            let unit = entity(world, *unit)?;
            let mut health = world.get_mut::<super::units::Health>(unit)?;
            health.hp = (*hp).clamp(Num::ZERO, health.max);
        }
        CommandKind::SetCredits { player, amount } => world.resource_mut::<super::production::Credits>().0[player.index()] = *amount,
        CommandKind::SetSupply { at, amount } => {
            let mut q = world.query::<(&SimId, &Pose, &mut super::economy::ResourceNode)>();
            let nearest = q.iter_mut(world).min_by(|a, b| a.1.pos.xz().distance(*at).cmp(&b.1.pos.xz().distance(*at)).then(a.0.cmp(b.0)));
            if let Some((.., mut node)) = nearest {
                node.remaining = (*amount).clamp(Num::ZERO, node.max);
            }
        }
        CommandKind::Remove { units } => {
            for unit in units.iter().filter_map(|u| entity(world, *u)).collect::<Vec<_>>() {
                world.despawn(unit);
            }
        }
        CommandKind::Experience { units, xp } => {
            for unit in units.iter().filter_map(|u| entity(world, *u)).collect::<Vec<_>>() {
                world.write_message(super::veterancy::Killed { victim: Entity::PLACEHOLDER, killer: Some(unit), worth: *xp });
            }
        }
        CommandKind::Spawn { player, name, pose, clear, .. } => {
            return world.run_system_cached_with(spawn, (*player, name.clone(), *pose, *clear)).unwrap_or_else(|e| {
                warn!("spawn: {e}");
                None
            });
        }
        CommandKind::Park { airfield } => {
            let airfield = entity(world, *airfield)?;
            if let Err(e) = world.run_system_cached_with(park, airfield) {
                warn!("park: {e}");
            }
        }
        CommandKind::Reveal { player, at, radius, ticks } => {
            let until = world.resource::<super::SimTick>().0 + ticks;
            world.spawn((Pose::at(*at), super::fog::Reveal { team: *player, radius: *radius }, SimId::default(), Expires(until)));
        }
    }
    None
}

/// The short name of a blueprint id, as scripts name them.
pub fn short(id: &str) -> &str {
    id.rsplit('/').next().unwrap_or(id)
}

/// Places the unit or finished structure named `name`: the blueprint whose short name it is,
/// else one whose id ends with it. A squad places its members at their formation slots.
#[allow(clippy::too_many_arguments)]
fn spawn(
    In((team, name, pose, clear)): In<(PlayerId, String, Pose, bool)>,
    mut commands: Commands,
    data: Res<super::GameData>,
    mut nav: ResMut<super::Nav>,
    mut models: ResMut<super::models::Models>,
    mut ids: ResMut<SimIds>,
) -> Option<Entity> {
    use crate::blueprint::UnitKind;
    let units = &data.catalog.units;
    let found =
        units.values().find(|d| short(&d.id) == name).or_else(|| units.values().filter(|d| d.id.ends_with(name.as_str())).min_by_key(|d| &d.id));
    let Some(def) = found else {
        warn!("spawn: no blueprint ends with {name:?}");
        return None;
    };
    // A squad with a build list (GLA's workers) stays one unit, as production rolls it out: its
    // members have no build list of their own to construct from.
    let builds = def.production.as_ref().is_some_and(|p| !p.build_list.is_empty());
    let members: Vec<(&crate::blueprint::UnitDef, Vec3n, bool)> = if def.squad.is_empty() || builds {
        vec![(def, Vec3n::ZERO, true)]
    } else {
        def.squad.iter().filter_map(|m| Some((data.catalog.unit(&m.unit)?, Vec3n::from_vec3(m.offset), m.leader))).collect()
    };
    let (mut first, mut leader_entity) = (None, None);
    for (def, offset, leader) in members {
        let mut pose = pose;
        pose.pos = pose.local_to_world(offset);
        let clearance = match def.kind {
            UnitKind::Structure if !clear => None,
            UnitKind::Structure => models.get_unit(&data.archive, &data.materials, def).map(|m| m.footprint_radius() * Num::HALF),
            _ => Some(def.movement.as_ref().map_or(Num::int(3), |m| Num::from_f32(m.radius).max(Num::ONE))),
        };
        if let Some(clearance) = clearance {
            let spot = super::units::nearest_passable(&nav, pose.pos.xz(), clearance);
            pose.pos = data.ground_n(spot);
        }
        let Some(e) = super::units::spawn_unit(&mut commands, &data, &mut nav, &mut models, &mut ids, def, team, pose) else {
            continue;
        };
        first.get_or_insert(e);
        if leader {
            leader_entity.get_or_insert(e);
        }
    }
    leader_entity.or(first)
}

/// Fills each free parking place of an airfield with the first plane it takes that has a model.
#[allow(clippy::too_many_arguments)]
fn park(
    In(field): In<Entity>,
    mut commands: Commands,
    data: Res<super::GameData>,
    mut nav: ResMut<super::Nav>,
    mut models: ResMut<super::models::Models>,
    mut ids: ResMut<SimIds>,
    mut fields: Query<(&Pose, &PlayerId, &mut super::air::Airfield)>,
) {
    use super::air::{Jet, yaw_of};
    let Ok((tf, &team, mut parking)) = fields.get_mut(field) else { return warn!("park: not an airfield") };
    for slot in 0..parking.slots.len() as u32 {
        let place = &parking.slots[slot as usize];
        if place.occupant.is_some() {
            continue;
        }
        let Some(plane) = place.types.iter().filter_map(|t| data.catalog.unit(t)).find(|d| d.art_path.is_some()) else { continue };
        let (at, outward) = parking.pose(tf, slot);
        let pose = Pose::at(data.ground_n(at.xz())).with_yaw(crate::pose::yaw_facing(outward));
        if let Some(jet) = super::units::spawn_unit(&mut commands, &data, &mut nav, &mut models, &mut ids, plane, team, pose) {
            parking.slots[slot as usize].occupant = Some(jet);
            commands.entity(jet).insert(Jet { home: Some((field, slot)), yaw: yaw_of(outward), ..Jet::new(plane) });
        }
    }
}

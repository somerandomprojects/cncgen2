//! Credits and unit production queues at production structures, using catalog costs and build times.

use bevy::prelude::*;

use crate::num::{Num, Vec3n, n};
use crate::pose::{Basis, Pose, yaw_facing};

use super::air::{Airfield, Jet, yaw_of};
use super::models::Models;
use super::movement::Exiting;
use super::players::SLOTS;
use super::power::PowerGrid;
use super::units::{MoveTarget, PlayerId, spawn_unit};
use super::upgrades::{StructureUpgrades, tier_unlocked};
use super::{DT, GameData, Nav, Step, ticks};
use crate::blueprint::{Production, ResearchEntry, UnitDef, UnitKind};

/// Most units a structure can have queued.
pub const MAX_QUEUE: usize = 9;

/// Each side's money; the mode script sets the starting amount.
#[derive(Resource, Default)]
pub struct Credits(pub [i64; SLOTS]);

/// A structure that builds units from its catalog build list.
#[derive(Component)]
pub struct Producer {
    /// Blueprint id of the structure.
    pub def: String,
    pub queue: Vec<String>,
    /// Ticks of work on the head of the queue: one a tick at full power, less on low power.
    pub work: Num,
    /// Where finished units drive to; only structures that roll units out have one.
    pub rally: Option<Vec3n>,
}

impl Producer {
    /// The producer for a unit of `def` standing at `transform`, if its blueprint builds or
    /// researches anything; `reach` is how far out of its front it rallies without a data point.
    pub fn of(data: &GameData, def: &UnitDef, transform: &Pose, reach: Num) -> Option<Producer> {
        let production = def.production.as_ref().filter(|p| !p.build_list.is_empty() || !p.research.is_empty())?;
        let rally = has_rally(def.kind, Some(production)).then(|| data.ground_n(default_rally(def, transform, reach).xz()));
        Some(Producer { def: def.id.clone(), queue: Vec::new(), work: Num::ZERO, rally })
    }

    /// Seconds of work done on the head of the queue.
    pub fn progress(&self) -> Num {
        self.work * DT
    }
}

/// Whether a producer has a rally point: only a structure with units on its build list. Vehicles
/// that research their own upgrades (harvesters) and research-only structures send nothing out.
pub fn has_rally(kind: UnitKind, production: Option<&Production>) -> bool {
    kind == UnitKind::Structure && production.is_some_and(|p| !p.build_list.is_empty())
}

/// Where a new production structure sends its units until the player sets a rally point: the
/// blueprint's `UserDefinedRallyPoint` (just outside the door), else its natural rally point,
/// else `reach` metres out of its front.
fn default_rally(def: &UnitDef, transform: &Pose, reach: Num) -> Vec3n {
    rally_from(def.user_rally.map(Vec3n::from_vec3), def.natural_rally.map(Vec3n::from_vec3), transform, reach)
}

fn rally_from(user: Option<Vec3n>, natural: Option<Vec3n>, transform: &Pose, reach: Num) -> Vec3n {
    match user.or(natural) {
        Some(local) => transform.pos + Basis::of(transform).apply(local),
        None => transform.pos + transform.forward_xz().extend_xz(Num::ZERO) * reach,
    }
}

/// A request to remove queue entry `index` at a producer, refunding its cost.
#[derive(Message)]
pub struct Cancel {
    pub producer: Entity,
    pub index: u32,
}

/// A request to queue a unit at a producer.
#[derive(Message)]
pub struct Enqueue {
    pub producer: Entity,
    pub unit: String,
}

/// Research at the head of a structure's queue finished.
#[derive(Message)]
pub struct ResearchDone {
    pub producer: Entity,
    pub team: PlayerId,
    pub upgrade: String,
}

pub fn plugin(app: &mut App) {
    app.init_resource::<Credits>()
        .add_message::<Enqueue>()
        .add_message::<Cancel>()
        .add_message::<ResearchDone>()
        .add_systems(FixedUpdate, (enqueue, cancel, build).chain().in_set(Step::Combat));
}

/// Build time in seconds; units without one in the data take 10 s.
pub fn build_time(data: &GameData, unit: &str) -> Num {
    data.catalog.unit(unit).and_then(|u| u.build_time).map(n).filter(|t| *t > Num::ZERO).unwrap_or(Num::int(10))
}

pub fn cost(data: &GameData, unit: &str) -> i64 {
    data.catalog.unit(unit).map_or(0, |u| u.cost.gold)
}

/// The research entry for `item` at the structure `producer`, if `item` is an upgrade it researches.
pub fn research_entry<'a>(data: &'a GameData, producer: &str, item: &str) -> Option<&'a ResearchEntry> {
    data.catalog.unit(producer)?.production.as_ref()?.research.iter().find(|r| r.upgrade == item)
}

/// Seconds to finish a queue entry: a unit, or research at `producer`.
pub fn item_time(data: &GameData, producer: &str, item: &str) -> Num {
    research_entry(data, producer, item).map_or_else(|| build_time(data, item), |r| n(r.build_time).max(Num::ratio(1, 10)))
}

/// Price of a queue entry: a unit, or research at `producer`.
pub fn item_cost(data: &GameData, producer: &str, item: &str) -> i64 {
    research_entry(data, producer, item).map_or_else(|| cost(data, item), |r| r.cost.gold)
}

/// Money is paid when the unit is queued, like the original games. Planes also need a free
/// parking place at the airfield for themselves and every plane queued before them. Locked
/// units wait for the structure's upgrade (see [`super::upgrades::tier_unlocked`]).
fn enqueue(
    mut requests: MessageReader<Enqueue>,
    mut credits: ResMut<Credits>,
    data: Res<GameData>,
    mut producers: Query<(&mut Producer, &PlayerId, Option<&Airfield>, Option<&StructureUpgrades>)>,
) {
    for req in requests.read() {
        let Ok((mut producer, team, airfield, upgrades)) = producers.get_mut(req.producer) else { continue };
        let price = cost(&data, &req.unit);
        let funds = &mut credits.0[team.index()];
        let unlocked = data
            .catalog
            .build_options(None, &producer.def)
            .iter()
            .find(|o| o.unit == req.unit)
            .is_some_and(|o| o.unlocked || upgrades.is_some_and(|u| tier_unlocked(&data.catalog, &producer.def, &u.0)));
        if !unlocked || producer.queue.len() >= MAX_QUEUE || *funds < price {
            continue;
        }
        if let Some(airfield) = airfield.filter(|a| a.takes(&req.unit))
            && !airfield.has_room(&req.unit, &producer.queue)
        {
            continue;
        }
        *funds -= price;
        producer.queue.push(req.unit.clone());
    }
}

fn cancel(mut requests: MessageReader<Cancel>, mut credits: ResMut<Credits>, data: Res<GameData>, mut producers: Query<(&mut Producer, &PlayerId)>) {
    for req in requests.read() {
        let Ok((mut producer, team)) = producers.get_mut(req.producer) else { continue };
        let index = req.index as usize;
        if index >= producer.queue.len() {
            continue;
        }
        let unit = producer.queue.remove(index);
        credits.0[team.index()] += item_cost(&data, &producer.def, &unit);
        if req.index == 0 {
            producer.work = Num::ZERO;
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn build(
    mut commands: Commands,
    data: Res<GameData>,
    mut nav: ResMut<Nav>,
    mut models: ResMut<Models>,
    mut ids: ResMut<crate::SimIds>,
    mut producers: Query<(Entity, &crate::SimId, &mut Producer, &Pose, &PlayerId, Option<&mut Airfield>)>,
    mut rolling: MessageWriter<super::animation::RollingOut>,
    mut researched: MessageWriter<ResearchDone>,
    grid: Res<PowerGrid>,
    players: Res<super::players::Players>,
) {
    for (entity, _, mut producer, tf, team, mut airfield) in producers.iter_mut().sort::<&crate::SimId>() {
        let Some(head) = producer.queue.first().cloned() else { continue };
        // A unit or research of `T` seconds takes `T × TICK_HZ` ticks of work; low power stretches
        // that by the faction's penalty.
        let total = Num::from_int(ticks(item_time(&data, &producer.def, &head)) as i64);
        // A faction's penalty of -100% or less would stop the clock (and divide by zero).
        producer.work = (producer.work + Num::ONE / grid.build_time_factor(&data, &players, *team).max(Num::ratio(1, 100))).min(total);
        if producer.work < total {
            continue;
        }
        // A finished plane waits for a parking place to come free.
        let parking = airfield.as_deref().filter(|a| a.takes(&head)).map(|a| a.free_slot(&head));
        if parking == Some(None) {
            continue;
        }
        producer.queue.remove(0);
        producer.work = Num::ZERO;
        if research_entry(&data, &producer.def, &head).is_some() {
            researched.write(ResearchDone { producer: entity, team: *team, upgrade: head });
            continue;
        }
        rolling.write(super::animation::RollingOut(entity));
        let Some(def) = data.catalog.unit(&head) else { continue };
        // Units leave from the structure's spawn point (or its front), facing the rally point.
        let basis = Basis::of(tf);
        let exit = data
            .catalog
            .unit(&producer.def)
            .and_then(|s| s.production.as_ref())
            .and_then(|p| p.spawn_point)
            .map_or(tf.pos + tf.forward_xz().extend_xz(Num::ZERO) * Num::int(30), |p| tf.pos + basis.apply(Vec3n::from_vec3(p)));
        let rally = producer.rally.unwrap_or(exit);
        // Ground units roll out through the door, nose first: they start inside on the door's
        // lane facing out, drive straight until clear of the structure, then head for the rally
        // point. Aircraft lift straight off the pad.
        let model = data.catalog.unit(&producer.def).and_then(|s| s.art_path.as_deref()).and_then(|path| models.peek(path));
        let door = model.and_then(|m| m.door().map(|door| (door, m.min, m.max))).filter(|_| def.kind != UnitKind::Aircraft);
        let (spawn, exiting) = match door {
            Some(((door, outward), min, max)) => {
                let clearance = def.movement.as_ref().map_or(Num::int(4), |m| n(m.radius)) + Num::int(6);
                let out = lane_exit(door, outward, min, max);
                let inside = door - outward * Num::int(6);
                let outside = door + outward * (out + clearance);
                let spawn = Pose::at(data.ground_n((tf.pos + basis.apply(inside)).xz())).with_yaw(yaw_facing(basis.apply(outward).xz()));
                let to = data.ground_n((tf.pos + basis.apply(outside)).xz());
                (spawn, Some(Exiting { to, then: rally }))
            }
            None => {
                let dir = (rally - exit).xz().normalize_or(tf.forward_xz());
                (Pose::at(data.ground_n(exit.xz())).with_yaw(yaw_facing(dir)), None)
            }
        };
        // Planes appear on their parking place, facing out.
        if let (Some(Some(slot)), Some(field)) = (parking, airfield.as_deref_mut()) {
            let (at, outward) = field.pose(tf, slot);
            let spawn = Pose::at(data.ground_n(at.xz())).with_yaw(yaw_facing(outward));
            if let Some(unit) = spawn_unit(&mut commands, &data, &mut nav, &mut models, &mut ids, def, *team, spawn) {
                field.slots[slot as usize].occupant = Some(unit);
                commands.entity(unit).insert(Jet { home: Some((entity, slot)), yaw: yaw_of(outward), ..Jet::new(def) });
            }
            continue;
        }
        if let Some(unit) = spawn_unit(&mut commands, &data, &mut nav, &mut models, &mut ids, def, *team, spawn) {
            match exiting {
                Some(exiting) => commands.entity(unit).insert(exiting),
                None => commands.entity(unit).insert(MoveTarget(Some(rally))),
            };
        }
    }
}

/// How far along its lane (`outward`, on the ground) a unit leaving through `door` is clear of
/// the model's box `min`..`max`, all in the structure's frame.
fn lane_exit(door: Vec3n, outward: Vec3n, min: Vec3n, max: Vec3n) -> Num {
    // Along an axis the lane barely moves on, it never leaves (and dividing would overflow).
    let at = |axis: Num, p: Num, lo: Num, hi: Num| {
        if axis > Num::ratio(1, 1000) {
            (hi - p) / axis
        } else if axis < -Num::ratio(1, 1000) {
            (lo - p) / axis
        } else {
            Num::MAX
        }
    };
    at(outward.x, door.x, min.x, max.x).min(at(outward.z, door.z, min.z, max.z)).max(Num::ZERO)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::blueprint::BuildEntry;

    fn v(x: i64, y: i64, z: i64) -> Vec3n {
        Vec3n::new(Num::from_int(x), Num::from_int(y), Num::from_int(z))
    }

    #[test]
    fn a_new_structure_rallies_to_its_data_point() {
        // es_barracks: `UserDefinedRallyPoint` (8.35, 0, 8.30) and `NaturalRallyPoint` (3.99, 0,
        // 3.99), game space; Bevy space flips X and Z.
        let p = |x, y, z| Vec3n::new(n(x), n(y), n(z));
        let user = p(-8.348587, 0.0, -8.296678);
        let natural = p(-3.99185, 0.0, -3.98987);
        let close = |a: Vec3n, b: Vec3n| a.abs_diff_eq(b, n(1e-4));
        let at = Pose::at(v(100, 5, 50));
        let reach = Num::int(40);
        assert!(close(rally_from(Some(user), Some(natural), &at, reach), p(91.65141, 5.0, 41.70332)));
        // Turned a quarter: the point turns with it.
        let turned = at.with_yaw(crate::num::Angle(Num::FRAC_PI_2));
        assert!(close(rally_from(Some(user), Some(natural), &turned, reach), p(91.70332, 5.0, 58.34859)));
        // Without a user point the natural one; without either, out of the front.
        assert!(close(rally_from(None, Some(natural), &at, reach), at.pos + natural));
        assert!(close(rally_from(None, None, &at, reach), v(100, 5, 10)));
    }

    #[test]
    fn a_unit_leaving_by_the_door_is_clear_where_its_lane_leaves_the_model() {
        let (min, max) = (v(-10, 0, -8), v(10, 12, 8));
        // Straight out along +Z from 5 m in: 3 m to the edge.
        assert_eq!(lane_exit(v(0, 0, 5), v(0, 0, 1), min, max), Num::int(3));
        // Out along -X from 2 m right of the middle: 12 m.
        assert_eq!(lane_exit(v(2, 0, 0), v(-1, 0, 0), min, max), Num::int(12));
        // On a slant, the nearer of the two edges it crosses: Z's at 3 / 0.8 m, not X's at 10 / 0.6.
        let slant = Vec3n::new(Num::ratio(3, 5), Num::ZERO, Num::ratio(4, 5));
        assert!((lane_exit(v(0, 0, 5), slant, min, max) - Num::ratio(15, 4)).abs() < Num::ratio(1, 1_000_000));
        // A door already outside the model: clear at once.
        assert_eq!(lane_exit(v(0, 0, 9), v(0, 0, 1), min, max), Num::ZERO);
    }

    #[test]
    fn only_structures_that_roll_units_out_have_a_rally_point() {
        let units = Production { build_list: vec![BuildEntry { product: "tank".into(), unlocked: true }], ..default() };
        let research = Production {
            research: vec![ResearchEntry {
                upgrade: "armor".into(),
                cost: default(),
                build_time: 10.0,
                target: "Self".into(),
                unlocked: true,
                mutually_exclusive: Vec::new(),
            }],
            ..default()
        };
        assert!(has_rally(UnitKind::Structure, Some(&units)));
        // A harvester researching its own upgrades sends nothing out.
        assert!(!has_rally(UnitKind::Vehicle, Some(&research)));
        assert!(!has_rally(UnitKind::Structure, Some(&research)));
        assert!(!has_rally(UnitKind::Structure, None));
    }
}

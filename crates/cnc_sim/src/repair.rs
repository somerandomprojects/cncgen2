//! Repair (`RtsRepairComponentData`): construction units fix damaged friendly structures. The
//! data gives the categories they may repair, how close they work (`MaxRepairDistance` from the
//! structure's edge) and the rate: `RepairAmountPerTick` health every `RepairInterval` seconds,
//! like a Generals dozer's repair.

use bevy::prelude::*;

use crate::num::{Num, n};
use crate::pose::Pose;

use super::construction::UnderConstruction;
use super::orders::{Order, OrderKind};
use super::players::Players;
use super::units::{Health, MoveTarget, PlayerId, Unit};
use super::{DT, GameData, Nav, SimTick, Step};
use crate::blueprint::RepairDef;

#[derive(Component, Debug, Clone)]
pub struct Repairer {
    pub def: RepairDef,
    /// Seconds into the current tick.
    timer: Num,
}

impl Repairer {
    pub fn new(def: &RepairDef) -> Self {
        Repairer { def: def.clone(), timer: Num::ZERO }
    }

    pub fn can_repair(&self, category: Option<&str>) -> bool {
        category.is_some_and(|c| self.def.categories.iter().any(|r| r == c))
    }

    /// Health restored over `dt` seconds of work: whole ticks only.
    pub fn work(&mut self, dt: Num) -> Num {
        let (interval, amount) = (n(self.def.interval), n(self.def.amount_per_tick));
        // Under a millisecond is no interval: dividing by it would overflow.
        if interval < Num::ratio(1, 1000) {
            return amount;
        }
        self.timer += dt;
        let ticks = (self.timer / interval).floor();
        self.timer -= ticks * interval;
        ticks * amount
    }

    /// Walking up to a job restarts the tick.
    pub fn pause(&mut self) {
        self.timer = Num::ZERO;
    }
}

/// Repairing a structure.
#[derive(Component, Debug, Clone, Copy)]
pub struct Repairing(pub Entity);

pub fn plugin(app: &mut App) {
    app.add_systems(FixedUpdate, start_repair.in_set(Step::Input).after(super::orders::apply_moves))
        .add_systems(FixedUpdate, repair.in_set(Step::Combat));
}

fn start_repair(
    mut commands: Commands,
    mut orders: MessageReader<Order>,
    data: Res<GameData>,
    repairers: Query<(&Pose, &Repairer, &PlayerId)>,
    targets: Query<(&Pose, &Unit, &PlayerId)>,
    players: Res<Players>,
) {
    for order in orders.read() {
        let OrderKind::Repair(target) = order.kind else { continue };
        let (Ok((tf, repairer, team)), Ok((ttf, tunit, tteam))) = (repairers.get(order.unit), targets.get(target)) else { continue };
        if !players.allied(*team, *tteam) || !repairer.can_repair(data.catalog.unit(&tunit.def).and_then(|d| d.category.as_deref())) {
            continue;
        }
        // Walk to the side of the structure nearest the repairer, like a builder to its site.
        let away = (tf.pos - ttf.pos).xz().normalize_or(ttf.forward_xz()).extend_xz(Num::ZERO);
        commands.entity(order.unit).insert((Repairing(target), MoveTarget(Some(ttf.pos + away * tunit.radius))));
    }
}

#[allow(clippy::type_complexity)]
fn repair(
    mut commands: Commands,
    tick: Res<SimTick>,
    nav: Res<Nav>,
    mut repairers: Query<(Entity, &Pose, &Unit, &PlayerId, &mut Repairer, &Repairing, &MoveTarget)>,
    mut targets: Query<(&Pose, &Unit, &PlayerId, &mut Health), (Without<Repairer>, Without<UnderConstruction>)>,
    players: Res<Players>,
) {
    for (e, tf, unit, team, mut repairer, job, mv) in &mut repairers {
        let Ok((ttf, tunit, tteam, mut health)) = targets.get_mut(job.0) else {
            commands.entity(e).remove::<Repairing>();
            continue;
        };
        if !players.allied(*team, *tteam) || health.hp >= health.max {
            commands.entity(e).remove::<Repairing>();
            continue;
        }
        // The model's footprint radius stands in for the distance to its edge; the unit can get no
        // closer than the nav cells its obstacle covers.
        let reach = tunit.radius + unit.radius + n(repairer.def.max_distance) + nav.cell();
        if tf.pos.xz().distance(ttf.pos.xz()) > reach {
            repairer.pause();
            if mv.0.is_none() {
                commands.entity(e).insert(MoveTarget(Some(ttf.pos)));
            }
            continue;
        }
        if mv.0.is_some() {
            commands.entity(e).insert(MoveTarget(None));
        }
        let before = health.hp;
        health.hp = (health.hp + repairer.work(DT)).min(health.max);
        if health.hp != before {
            debug!("{:.1}s: {e} repairs {}: {:.0}/{:.0}", tick.secs(), job.0, health.hp, health.max);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// eu_constructionunit: structure categories, 1.5 m, 10 health every 1 s.
    fn dozer() -> Repairer {
        Repairer::new(&RepairDef {
            categories: ["ProductionStructure", "CoreStructure", "TechnologyStructure", "DefenseStructure", "11"].map(String::from).to_vec(),
            max_distance: 1.5,
            min_distance: 0.25,
            interval: 1.0,
            amount_per_tick: 10.0,
        })
    }

    #[test]
    fn repairs_whole_ticks_of_the_data_rate() {
        let mut r = dozer();
        assert_eq!(r.work(n(0.6)), Num::ZERO);
        assert_eq!(r.work(n(0.6)), Num::int(10), "first tick after a second");
        assert_eq!(r.work(Num::int(2)), Num::int(20));
        r.pause();
        assert_eq!(r.work(n(0.9)), Num::ZERO, "walking off restarts the tick");
    }

    #[test]
    fn without_an_interval_every_tick_repairs() {
        let mut r = dozer();
        r.def.interval = 0.0;
        assert_eq!(r.work(DT), Num::int(10));
        assert_eq!(r.work(DT), Num::int(10));
    }

    #[test]
    fn only_structures_are_repaired() {
        let r = dozer();
        assert!(r.can_repair(Some("CoreStructure")) && r.can_repair(Some("DefenseStructure")));
        assert!(!r.can_repair(Some("MediumArmorVehicle")) && !r.can_repair(Some("Infantry")) && !r.can_repair(None));
    }
}

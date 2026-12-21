//! Base power: each finished structure produces or uses the power its blueprint lists. A side
//! whose structures use more than they produce is on low power, and like Generals it then builds
//! slower (by the faction's `StructurePowerPenalty`), its powered defenses go offline and its
//! superweapons stop charging.

use bevy::prelude::*;

use super::animation::{Dying, WorkClip};
use super::construction::UnderConstruction;
use super::players::Players;
use super::players::SLOTS;
use super::units::{PlayerId, Structure, Unit};
use super::{GameData, Step};
use crate::num::Num;

/// Power totals of one side.
#[derive(Clone, Copy, Default, Debug, PartialEq)]
pub struct Balance {
    pub produced: i64,
    pub used: i64,
}

impl Balance {
    /// Generals' rule: power is sufficient while production covers consumption.
    pub fn low(&self) -> bool {
        self.used > self.produced
    }
}

/// Build time multiplier for a side on `low` power whose faction adds `increase_percent`.
pub fn build_time_factor(low: bool, increase_percent: Option<i64>) -> Num {
    match (low, increase_percent) {
        (true, Some(p)) => Num::from_int(100 + p) / Num::int(100),
        _ => Num::ONE,
    }
}

#[derive(Resource, Default, PartialEq)]
pub struct PowerGrid(pub [Balance; SLOTS]);

impl PowerGrid {
    pub fn low(&self, team: PlayerId) -> bool {
        self.0[team.index()].low()
    }

    /// How much longer production takes for `team` right now.
    pub fn build_time_factor(&self, data: &GameData, players: &Players, team: PlayerId) -> Num {
        let increase = data.catalog.faction(players.faction(team)).and_then(|f| f.low_power_build_time_increase);
        build_time_factor(self.low(team), increase)
    }
}

/// A powered structure switched off by low power: its weapons don't fire.
#[derive(Component)]
pub struct Unpowered;

pub fn plugin(app: &mut App) {
    app.init_resource::<PowerGrid>().add_systems(FixedUpdate, (tally, switch_off).chain().after(Step::Movement).before(Step::Combat));
}

fn tally(
    data: Res<GameData>,
    mut grid: ResMut<PowerGrid>,
    structures: Query<(&Unit, &PlayerId), (With<Structure>, Without<UnderConstruction>, Without<Dying>)>,
) {
    let mut totals = [Balance::default(); SLOTS];
    for (unit, team) in &structures {
        if let Some(power) = data.catalog.unit(&unit.def).and_then(|d| d.power.as_ref()) {
            let t = &mut totals[team.index()];
            t.produced += power.produced;
            t.used += power.used;
        }
    }
    grid.set_if_neq(PowerGrid(totals));
}

/// Structures that use power go offline while their side is low, and back on when it recovers.
fn switch_off(
    mut commands: Commands,
    data: Res<GameData>,
    grid: Res<PowerGrid>,
    structures: Query<(Entity, &super::SimId, &Unit, &PlayerId, Has<Unpowered>), With<Structure>>,
) {
    for (e, _, unit, team, off) in structures.iter().sort::<&super::SimId>() {
        let uses = data.catalog.unit(&unit.def).and_then(|d| d.power.as_ref()).is_some_and(|p| p.used > 0);
        let want_off = uses && grid.low(*team);
        // Structures with a switched-off clip (the orbital cannon's `Off`) show it.
        if want_off && !off {
            commands.entity(e).insert((Unpowered, WorkClip::once(&["_off"])));
        } else if !want_off && off {
            commands.entity(e).remove::<(Unpowered, WorkClip)>();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn power_is_low_only_when_use_exceeds_production() {
        // Generals' Energy::hasSufficientPower: production >= consumption.
        assert!(!Balance { produced: 110, used: 110 }.low());
        assert!(!Balance { produced: 200, used: 30 }.low());
        assert!(Balance { produced: 110, used: 130 }.low());
        assert!(!Balance::default().low());
    }

    #[test]
    fn low_power_adds_the_faction_penalty_to_build_time() {
        // StaticData/StructurePowerPenalty: PercentageBuildTimeIncrease = 33.
        assert_eq!(build_time_factor(true, Some(33)), Num::ratio(133, 100));
        assert_eq!(build_time_factor(false, Some(33)), Num::ONE);
        assert_eq!(build_time_factor(true, None), Num::ONE);
    }
}

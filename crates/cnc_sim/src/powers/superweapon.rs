//! Superweapon structures. A finished structure with `RtsSuperWeaponComponentData` enables the
//! player ability it names (`AbilityToUnlock`) and counts down that ability's `RechargeTime`
//! from completion; firing restarts the countdown, and losing the structure loses the power.
//! Each structure charges on its own, so a second one is a second shot.

use bevy::prelude::*;

use super::{Launch, Powers, data};
use crate::construction::UnderConstruction;
use crate::lookup::LookupMap;
use crate::num::{Num, n};
use crate::power::Unpowered;
use crate::units::{PlayerId, Structure, Unit};
use crate::{GameData, Step, TICK_HZ, ticks};

#[derive(Component)]
pub struct Superweapon {
    /// Ability asset the structure fires.
    pub ability: String,
    /// Seconds a full charge takes.
    pub recharge: Num,
    /// Ticks a full charge takes.
    charge: u64,
    /// Ticks until charged.
    remaining: u64,
    /// Seconds before the strike lands that the structure discharges (its fire threshold).
    lead: Num,
    /// Ticks until the structure discharges for a launched strike. Like the animation package's
    /// signals (which never deactivate themselves), the discharge stays raised once reached,
    /// until the next full charge.
    fire_in: Option<u64>,
}

impl Superweapon {
    fn new(ability: String, recharge: Num, lead: Num) -> Self {
        let charge = ticks(recharge);
        Superweapon { ability, recharge, charge, remaining: charge, lead, fire_in: None }
    }

    pub fn ready(&self) -> bool {
        self.remaining == 0
    }

    /// Seconds until charged.
    pub fn remaining(&self) -> Num {
        Num::from_int(self.remaining as i64) / Num::int(TICK_HZ as i32)
    }

    /// The `FireSuperWeapon` animation signal.
    pub fn firing(&self) -> bool {
        self.fire_in == Some(0)
    }

    /// Spends the charge on a strike landing `delay` seconds from now.
    fn discharge(&mut self, delay: Num) {
        self.remaining = self.charge;
        self.fire_in = Some(ticks(delay - self.lead));
    }

    /// One tick; charging pauses while the structure is switched off.
    fn tick(&mut self, powered: bool) {
        if powered {
            self.remaining = self.remaining.saturating_sub(1);
        }
        self.fire_in = if self.ready() { None } else { self.fire_in.map(|t| t.saturating_sub(1)) };
    }
}

pub fn plugin(app: &mut App) {
    app.add_systems(FixedUpdate, (arm, discharge, countdown, sync_powers).chain().in_set(Step::Combat));
}

/// Finished superweapon structures start charging; the countdown begins on completion.
fn arm(
    mut commands: Commands,
    data: Res<GameData>,
    // Lookup-only: filled and read per structure in `SimId` order.
    mut recharge_of: Local<LookupMap<String, Num>>,
    structures: Query<(Entity, &crate::SimId, &Unit), (With<Structure>, With<PlayerId>, Without<UnderConstruction>, Without<Superweapon>)>,
) {
    for (entity, _, unit) in structures.iter().sort::<&crate::SimId>() {
        let Some(sw) = data.catalog.unit(&unit.def).and_then(|d| d.superweapon.as_ref()) else { continue };
        let Some(ability) = sw.ability.clone() else { continue };
        let recharge = *recharge_of.get_or_insert_with(ability.clone(), || match data::ability_data(&data.archive, &ability) {
            Ok(a) => data::recharge(&a),
            Err(e) => {
                warn!("superweapon ability {ability}: {e:#}");
                Num::ZERO
            }
        });
        commands.entity(entity).insert(Superweapon::new(ability, recharge, n(sw.fire_threshold)));
    }
}

/// A fired superweapon power discharges one of the team's charged structures for that ability.
fn discharge(mut launches: MessageReader<Launch>, mut structures: Query<(&crate::SimId, &mut Superweapon, &PlayerId)>) {
    for launch in launches.read() {
        // The first built of the team's charged ones.
        let found =
            structures.iter_mut().sort::<&crate::SimId>().find(|(_, sw, team)| **team == launch.team && sw.ability == launch.ability && sw.ready());
        let Some((_, mut sw, _)) = found else {
            continue;
        };
        sw.discharge(launch.delay);
    }
}

/// Charging pauses while low power has the structure switched off, like Generals' countdown.
fn countdown(mut structures: Query<(&mut Superweapon, Has<Unpowered>)>) {
    for (mut sw, unpowered) in &mut structures {
        sw.tick(!unpowered);
    }
}

/// Each player's superweapon powers show their structures: locked without one, otherwise
/// recharging until the first of them is charged.
fn sync_powers(mut powers: ResMut<Powers>, structures: Query<(&crate::SimId, &Superweapon, &PlayerId)>) {
    for (player, power) in powers.slots_mut().filter(|(_, p)| p.superweapon) {
        let mine: Vec<&Superweapon> = structures
            .iter()
            .sort::<&crate::SimId>()
            .filter(|(_, sw, team)| **team == player && power.grants(&sw.ability))
            .map(|(_, sw, _)| sw)
            .collect();
        power.structures = mine.len() as u32;
        power.cooldown = mine.iter().map(|sw| sw.remaining).min().unwrap_or(0);
        if let Some(sw) = mine.first() {
            power.recharge = sw.recharge.max(Num::ONE);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn charge_ticks(sw: &mut Superweapon, powered: impl Fn(u64) -> bool) -> u64 {
        let mut tick = 0;
        while !sw.ready() {
            sw.tick(powered(tick));
            tick += 1;
        }
        tick
    }

    #[test]
    fn a_charge_takes_its_recharge_time_and_pauses_while_unpowered() {
        let mut sw = Superweapon::new("nuke".into(), Num::int(10), Num::ZERO);
        assert_eq!(charge_ticks(&mut sw, |_| true), 300, "10 s at 30 ticks a second");
        sw.discharge(Num::ZERO);
        assert_eq!(charge_ticks(&mut sw, |t| t >= 60), 360, "two seconds switched off");
    }

    #[test]
    fn the_structure_discharges_its_lead_before_the_strike_lands() {
        let mut sw = Superweapon::new("nuke".into(), Num::int(10), Num::ONE);
        charge_ticks(&mut sw, |_| true);
        sw.discharge(Num::int(3));
        let fired_on = (1..=300).find(|_| {
            sw.tick(true);
            sw.firing()
        });
        assert_eq!(fired_on, Some(60), "2 s after launch, 1 s before the 3 s delay runs out");
        sw.tick(true);
        assert!(sw.firing(), "the signal stays raised");
    }
}

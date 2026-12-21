//! Limited ammunition (`RtsAmmoComponentData`): a magazine shared by some of a unit's weapons.
//!
//! Only fixed-wing aircraft carry one in the data. Like Generals' `RETURN_TO_BASE_TO_RELOAD`
//! weapons, it refills only while the aircraft is parked at its airfield (see [`super::air`]),
//! one shot per `ReloadTimePerShot`, so a half-empty magazine takes half as long as an empty one
//! (`JetOrHeliReloadAmmoState` biases the clip reload time by the fraction missing).

use bevy::prelude::*;

use crate::blueprint::AmmoDef;
use crate::num::{Num, n};

#[derive(Component, Debug, Clone, PartialEq)]
pub struct Ammo {
    pub shots: u32,
    pub capacity: u32,
    /// Seconds per shot loaded.
    pub reload_per_shot: Num,
    /// Once emptied, the weapons stay silent until the magazine is full again.
    pub disable_until_full: bool,
    /// Weapon spec names that draw on this magazine.
    pub weapons: Vec<String>,
    /// Seconds spent loading the next shot.
    progress: Num,
    locked: bool,
}

impl Ammo {
    /// A full magazine.
    pub fn new(def: &AmmoDef) -> Self {
        Ammo {
            shots: def.shots,
            capacity: def.shots,
            reload_per_shot: n(def.reload_per_shot),
            disable_until_full: def.disable_until_full,
            weapons: def.weapons.clone(),
            progress: Num::ZERO,
            locked: false,
        }
    }

    pub fn feeds(&self, weapon: &str) -> bool {
        self.weapons.iter().any(|w| w == weapon)
    }

    pub fn can_fire(&self) -> bool {
        self.shots > 0 && !self.locked
    }

    pub fn is_empty(&self) -> bool {
        self.shots == 0
    }

    pub fn is_full(&self) -> bool {
        self.shots >= self.capacity
    }

    /// Uses one shot.
    pub fn spend(&mut self) {
        self.shots = self.shots.saturating_sub(1);
        if self.shots == 0 && self.disable_until_full {
            self.locked = true;
        }
    }

    /// Loads shots for `dt` seconds of reloading.
    pub fn reload(&mut self, dt: Num) {
        if self.is_full() {
            self.progress = Num::ZERO;
            self.locked = false;
            return;
        }
        if self.reload_per_shot <= Num::ZERO {
            self.shots = self.capacity;
        } else {
            self.progress += dt;
            while self.progress >= self.reload_per_shot && self.shots < self.capacity {
                self.progress -= self.reload_per_shot;
                self.shots += 1;
            }
        }
        if self.is_full() {
            self.progress = Num::ZERO;
            self.locked = false;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The EU bomber's magazine: `NumberOfShots` 3, `ReloadTimePerShot` 1000 ms, for `Bombs`.
    fn bomber(disable_until_full: bool) -> Ammo {
        Ammo::new(&AmmoDef { shots: 3, reload_per_shot: 1.0, disable_until_full, weapons: vec!["Bombs".into()] })
    }

    #[test]
    fn each_shot_uses_one_round_until_the_magazine_is_empty() {
        let mut ammo = bomber(false);
        assert!(ammo.feeds("Bombs") && !ammo.feeds("Sidewinder"));
        for left in [2, 1, 0] {
            assert!(ammo.can_fire());
            ammo.spend();
            assert_eq!(ammo.shots, left);
        }
        assert!(!ammo.can_fire() && ammo.is_empty());
    }

    #[test]
    fn reload_takes_the_per_shot_time_for_each_missing_round() {
        let mut ammo = bomber(false);
        ammo.spend();
        ammo.spend();
        ammo.spend();
        ammo.reload(n(0.9));
        assert_eq!(ammo.shots, 0);
        ammo.reload(n(0.2));
        assert_eq!(ammo.shots, 1, "one round after a second");
        ammo.reload(Num::ONE);
        assert_eq!(ammo.shots, 2);
        assert!(ammo.can_fire(), "a partly loaded magazine fires unless the data says otherwise");
        ammo.reload(Num::int(5));
        assert!(ammo.is_full() && ammo.shots == 3, "never past capacity");

        let mut half = bomber(false);
        half.spend();
        half.reload(Num::ONE);
        assert!(half.is_full(), "one missing round reloads in one round's time");
    }

    #[test]
    fn disable_until_full_reload_holds_fire_while_reloading() {
        let mut ammo = bomber(true);
        ammo.spend();
        assert!(ammo.can_fire(), "only an emptied magazine locks");
        ammo.spend();
        ammo.spend();
        ammo.reload(Num::int(2));
        assert_eq!(ammo.shots, 2);
        assert!(!ammo.can_fire());
        ammo.reload(Num::ONE);
        assert!(ammo.can_fire());
    }
}

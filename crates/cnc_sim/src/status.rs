//! Timed status effects on units (from general powers): disables, attack locks, blinding,
//! damage/armour/speed modifiers, regeneration, burning and cloaking.

use bevy::prelude::*;

use super::powers::data::StatusEffect;
use super::units::Health;
use super::{DT, Step};
use crate::num::Num;

#[derive(Component, Default)]
pub struct Status {
    /// Active effects with their remaining seconds.
    pub effects: Vec<(StatusEffect, Num)>,
}

impl Status {
    /// Adds an effect, refreshing an active one of the same kind to the longer duration.
    pub fn apply(&mut self, effect: StatusEffect, duration: Num) {
        let same = |e: &StatusEffect| std::mem::discriminant(e) == std::mem::discriminant(&effect);
        match self.effects.iter_mut().find(|(e, _)| same(e)) {
            Some(slot) => *slot = (effect, slot.1.max(duration)),
            None => self.effects.push((effect, duration)),
        }
    }

    fn any(&self, f: impl Fn(&StatusEffect) -> bool) -> bool {
        self.effects.iter().any(|(e, _)| f(e))
    }

    fn product(&self, f: impl Fn(&StatusEffect) -> Option<Num>) -> Num {
        self.effects.iter().filter_map(|(e, _)| f(e)).fold(Num::ONE, |p, m| p * m)
    }

    pub fn disabled(&self) -> bool {
        self.any(|e| matches!(e, StatusEffect::Disable))
    }

    /// Weapons can't fire (disabled or attack-locked).
    pub fn can_attack(&self) -> bool {
        !self.any(|e| matches!(e, StatusEffect::Disable | StatusEffect::AttackLock))
    }

    /// Range cap from blinding, if any.
    pub fn sight_cap(&self) -> Option<Num> {
        self.effects.iter().filter_map(|(e, _)| if let StatusEffect::Blind(r) = e { Some(*r) } else { None }).reduce(Num::min)
    }

    pub fn damage_mult(&self) -> Num {
        self.product(|e| if let StatusEffect::DamageMult(m) = e { Some(*m) } else { None })
    }

    pub fn armor_mult(&self) -> Num {
        self.product(|e| if let StatusEffect::ArmorMult(m) = e { Some(*m) } else { None })
    }

    pub fn speed_mult(&self) -> Num {
        if self.disabled() {
            return Num::ZERO;
        }
        self.product(|e| if let StatusEffect::SpeedMult(m) = e { Some(*m) } else { None })
    }

    pub fn cloaked(&self) -> bool {
        self.any(|e| matches!(e, StatusEffect::Cloak))
    }

    /// `dt` seconds of regeneration and burning; expired effects drop off.
    pub fn tick(&mut self, health: &mut Health, dt: Num) {
        for (effect, remaining) in &mut self.effects {
            match effect {
                StatusEffect::Regen(hps) => health.hp = (health.hp + *hps * dt).min(health.max),
                StatusEffect::Burn(dps) => health.take(dps.saturating_mul(dt)),
                _ => {}
            }
            *remaining -= dt;
        }
        self.effects.retain(|(_, r)| *r > Num::ZERO);
    }
}

/// Helpers for systems that see an optional `Status`.
pub fn can_attack(s: Option<&Status>) -> bool {
    s.is_none_or(Status::can_attack)
}

pub fn speed_mult(s: Option<&Status>) -> Num {
    s.map_or(Num::ONE, Status::speed_mult)
}

pub fn damage_mult(s: Option<&Status>) -> Num {
    s.map_or(Num::ONE, Status::damage_mult)
}

pub fn armor_mult(s: Option<&Status>) -> Num {
    s.map_or(Num::ONE, Status::armor_mult)
}

pub fn cloaked(s: Option<&Status>) -> bool {
    s.is_some_and(Status::cloaked)
}

pub fn sight_cap(s: Option<&Status>) -> Option<Num> {
    s.and_then(Status::sight_cap)
}

pub fn plugin(app: &mut App) {
    app.add_systems(FixedUpdate, tick.in_set(Step::Combat));
}

/// Regeneration and burning tick every tick.
fn tick(mut q: Query<(&mut Status, &mut Health)>) {
    for (mut status, mut health) in &mut q {
        status.tick(&mut health, DT);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::num::n;

    #[test]
    fn reapplying_an_effect_takes_the_new_value_and_the_longer_duration() {
        let mut s = Status::default();
        s.apply(StatusEffect::DamageMult(n(2.0)), Num::int(10));
        s.apply(StatusEffect::DamageMult(n(1.5)), Num::int(1));
        assert_eq!(s.damage_mult(), n(1.5));
        assert_eq!(s.effects, [(StatusEffect::DamageMult(n(1.5)), Num::int(10))]);
    }

    #[test]
    fn effects_shape_what_a_unit_can_do() {
        let mut s = Status::default();
        let five = Num::int(5);
        assert!(s.can_attack() && !s.cloaked() && s.sight_cap().is_none());
        assert_eq!((s.damage_mult(), s.armor_mult(), s.speed_mult()), (Num::ONE, Num::ONE, Num::ONE));
        s.apply(StatusEffect::SpeedMult(n(0.5)), five);
        s.apply(StatusEffect::ArmorMult(n(0.8)), five);
        s.apply(StatusEffect::Blind(n(30.0)), five);
        s.apply(StatusEffect::Cloak, five);
        assert_eq!((s.speed_mult(), s.armor_mult(), s.sight_cap()), (n(0.5), n(0.8), Some(n(30.0))));
        assert!(s.cloaked() && s.can_attack());
        s.apply(StatusEffect::AttackLock, five);
        assert!(!s.can_attack() && s.speed_mult() == n(0.5), "attack lock leaves movement alone");
        s.apply(StatusEffect::Disable, five);
        assert_eq!(s.speed_mult(), Num::ZERO, "disabled units stop");
        // Units without a Status are unaffected.
        assert!(can_attack(None) && !cloaked(None) && sight_cap(None).is_none());
        assert_eq!((speed_mult(None), damage_mult(None), armor_mult(None)), (Num::ONE, Num::ONE, Num::ONE));
    }

    #[test]
    fn tick_heals_burns_and_expires() {
        let mut healed = Status::default();
        healed.apply(StatusEffect::Regen(n(50.0)), n(1.5));
        let mut healed_health = Health { hp: Num::int(80), max: Num::int(100) };
        let mut burnt = Status::default();
        burnt.apply(StatusEffect::Burn(n(10.0)), n(0.5));
        let mut burnt_health = Health { hp: Num::int(80), max: Num::int(100) };

        healed.tick(&mut healed_health, Num::ONE);
        burnt.tick(&mut burnt_health, Num::ONE);
        assert_eq!(healed_health.hp, Num::int(100), "regeneration stops at max health");
        assert_eq!(healed.effects.len(), 1, "0.5 s left");
        assert_eq!(burnt_health.hp, Num::int(70));
        assert!(burnt.effects.is_empty(), "expired");
    }

    #[test]
    fn a_tick_burns_its_share_of_the_rate() {
        let mut burning = Status::default();
        burning.apply(StatusEffect::Burn(n(10.0)), Num::ONE);
        let mut health = Health { hp: Num::int(80), max: Num::int(100) };
        burning.tick(&mut health, Num::HALF);
        assert_eq!(health.hp, Num::int(75));
        assert_eq!(burning.effects, [(StatusEffect::Burn(n(10.0)), Num::HALF)]);
    }
}

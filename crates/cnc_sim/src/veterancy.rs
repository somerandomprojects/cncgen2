//! Unit veterancy from the blueprints' `RtsVeterancyComponentData`: a unit that lands the killing
//! shot earns the victim's `ExperienceGrantedOnDeath`; each level it reaches (`ExperienceRequired`,
//! cumulative) applies that level's self effects for good: extra maximum health, regeneration
//! while idle, faster fire, more armour.

use bevy::prelude::*;

use super::units::{Armored, AttackTarget, Health, MoveTarget, Speed, Unit, WeaponSlot, Weapons};
use super::{DT, GameData, Step};
use crate::blueprint::{Armor, Effect, Evaluation, VeterancyLevel};
use crate::num::{Num, n};

/// Who last hit this unit, credited if it dies.
#[derive(Component)]
pub struct LastAttacker(pub Entity);

/// A unit died; `killer` fired the last shot.
#[derive(Message)]
pub struct Killed {
    pub victim: Entity,
    pub killer: Option<Entity>,
    pub worth: i64,
}

/// Experience and the level reached (0 = none).
#[derive(Component, Default, Debug)]
pub struct Veterancy {
    pub xp: i64,
    pub level: u32,
}

/// Health per second regained while neither moving nor attacking.
#[derive(Component, Default)]
pub struct IdleRegen(pub Num);

/// A unit reached a new veterancy level.
#[derive(Message, Clone, Copy, Debug)]
pub struct LeveledUp {
    pub unit: Entity,
    pub level: u32,
}

pub fn plugin(app: &mut App) {
    app.add_message::<Killed>().add_message::<LeveledUp>().add_systems(FixedUpdate, (track, gain_experience, idle_regen).chain().in_set(Step::Late));
}

/// Levels reached with `xp` experience.
pub fn level_for(levels: &[VeterancyLevel], xp: i64) -> u32 {
    levels.iter().take_while(|l| xp >= l.experience).count() as u32
}

/// `base` changed by `amount` the way `mode` says.
fn evaluate(mode: Evaluation, base: Num, amount: Num) -> Num {
    match mode {
        Evaluation::Additive => base + amount,
        Evaluation::Multiplicative => base * amount,
        Evaluation::FinalOverride => amount,
    }
}

/// Applies one level's effect to a unit's stats.
pub fn apply_effect(effect: &Effect, health: &mut Health, armor: &mut Armor, speed: &mut Num, weapons: &mut [WeaponSlot], regen: &mut Num) {
    let named = |slot: &WeaponSlot, weapon: &str| weapon.is_empty() || slot.def.name == weapon;
    match effect {
        Effect::MaxHealth(extra) => {
            health.max += n(*extra);
            health.hp += n(*extra);
        }
        Effect::RegenWhenIdle(hps) => *regen += n(*hps),
        Effect::RateOfFire { weapon, change, mode } => {
            for slot in weapons.iter_mut().filter(|s| named(s, weapon)) {
                slot.stats.rate_of_fire = evaluate(*mode, slot.stats.rate_of_fire, n(*change)).max(Num::ratio(1, 20));
            }
        }
        Effect::DamageRating { weapon, amount, mode } => {
            for slot in weapons.iter_mut().filter(|s| named(s, weapon)) {
                slot.stats.damage = Num::from_int(evaluate(*mode, slot.stats.damage, n(*amount)).round_int());
            }
        }
        Effect::ArmorRating { amount, mode } => armor.rating = evaluate(*mode, Num::from_int(armor.rating), n(*amount)).round_int(),
        Effect::MovementRate { amount, mode } => *speed = evaluate(*mode, *speed, n(*amount)).max(Num::ZERO),
        Effect::Other(_) => {}
    }
}

/// New units with veterancy data start a record.
fn track(mut commands: Commands, data: Res<GameData>, units: Query<(Entity, &Unit), (Added<Unit>, Without<Veterancy>)>) {
    for (e, unit) in &units {
        if data.catalog.unit(&unit.def).is_some_and(|d| !d.veterancy.is_empty()) {
            commands.entity(e).insert(Veterancy::default());
        }
    }
}

#[allow(clippy::type_complexity)]
fn gain_experience(
    mut commands: Commands,
    data: Res<GameData>,
    mut killed: MessageReader<Killed>,
    mut units: Query<(&mut Unit, &mut Veterancy, &mut Health, &mut Armored, Option<&mut Weapons>, Option<&mut IdleRegen>)>,
    mut leveled: MessageWriter<LeveledUp>,
) {
    for Killed { killer, worth, victim } in killed.read() {
        let Some(killer) = *killer else { continue };
        if killer == *victim {
            continue;
        }
        let Ok((mut unit, mut vet, mut health, mut armor, weapons, regen)) = units.get_mut(killer) else { continue };
        // Dead units earn nothing.
        if health.hp <= Num::ZERO {
            continue;
        }
        let Some(def) = data.catalog.unit(&unit.def) else { continue };
        vet.xp += worth;
        let level = level_for(&def.veterancy, vet.xp);
        if level <= vet.level {
            continue;
        }
        let mut speed = unit.speed;
        let mut extra_regen = Num::ZERO;
        let mut no_weapons = Vec::new();
        let mut weapons = weapons;
        let slots = weapons.as_deref_mut().map_or(&mut no_weapons[..], |w| &mut w.0[..]);
        for gained in &def.veterancy[vet.level as usize..level as usize] {
            for effect in &gained.effects {
                apply_effect(effect, &mut health, &mut armor.0, &mut speed, slots, &mut extra_regen);
            }
        }
        unit.speed = speed;
        if extra_regen > Num::ZERO {
            match regen {
                Some(mut r) => r.0 += extra_regen,
                None => {
                    commands.entity(killer).insert(IdleRegen(extra_regen));
                }
            }
        }
        info!("{} reached veterancy level {level} ({} xp)", unit.def, vet.xp);
        vet.level = level;
        leveled.write(LeveledUp { unit: killer, level });
    }
}

fn idle_regen(mut units: Query<(&IdleRegen, &mut Health, &MoveTarget, &AttackTarget, Option<&Speed>)>) {
    for (regen, mut health, mv, atk, speed) in &mut units {
        let idle = mv.0.is_none() && atk.0.is_none() && speed.is_none_or(|s| s.0.abs() < Num::ratio(1, 10));
        if idle && health.hp > Num::ZERO {
            health.hp = (health.hp + regen.0 * DT).min(health.max);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::blueprint::{Evaluation, WeaponDef};

    /// The EU medium cannon tank's levels: 3, 6 and 10 experience; +90 health, 5 health/s
    /// idle regeneration, then 0.22 s off the time between shots.
    fn tank_levels() -> Vec<VeterancyLevel> {
        vec![
            VeterancyLevel { experience: 3, effects: vec![Effect::MaxHealth(90.0)] },
            VeterancyLevel { experience: 6, effects: vec![Effect::RegenWhenIdle(5.0)] },
            VeterancyLevel { experience: 10, effects: vec![Effect::RateOfFire { weapon: String::new(), change: -0.22, mode: Evaluation::Additive }] },
        ]
    }

    fn cannon(rate_of_fire: Num) -> WeaponSlot {
        WeaponSlot::new(&WeaponDef {
            name: "Cannon".into(),
            enabled: true,
            display_name_key: None,
            range: 35.0,
            min_range: 0.0,
            optimal_range: 1.0,
            damage: 85,
            rate_of_fire: rate_of_fire.to_f32(),
            first_shot_delay: 0.0,
            damage_delay: 0.0,
            bonuses: Vec::new(),
            target: "Ground".into(),
            direct_damage: true,
            drive_by: false,
            suicidal: false,
            projectile_speed: None,
            hit_rate: None,
            mount: None,
        })
    }

    #[test]
    fn experience_thresholds_are_cumulative() {
        let levels = tank_levels();
        assert_eq!(level_for(&levels, 0), 0);
        assert_eq!(level_for(&levels, 2), 0);
        assert_eq!(level_for(&levels, 3), 1);
        assert_eq!(level_for(&levels, 9), 2);
        assert_eq!(level_for(&levels, 10), 3);
        assert_eq!(level_for(&levels, 500), 3, "no level past the last");
    }

    #[test]
    fn level_effects_raise_health_regen_and_fire_rate() {
        let (mut health, mut armor, mut speed, mut regen) =
            (Health { hp: Num::int(330), max: Num::int(660) }, Armor::default(), Num::int(11), Num::ZERO);
        let mut weapons = vec![cannon(n(2.8))];
        for level in tank_levels() {
            for effect in &level.effects {
                apply_effect(effect, &mut health, &mut armor, &mut speed, &mut weapons, &mut regen);
            }
        }
        assert_eq!((health.hp, health.max), (Num::int(420), Num::int(750)), "extra health is added to both");
        assert_eq!(regen, Num::int(5));
        assert!((weapons[0].stats.rate_of_fire - n(2.58)).abs() < Num::ratio(1, 100_000));
        assert_eq!(speed, Num::int(11));
    }

    #[test]
    fn armour_and_named_weapon_effects() {
        let (mut health, mut armor, mut speed, mut regen) =
            (Health { hp: Num::int(100), max: Num::int(100) }, Armor { rating: 3, ..default() }, Num::int(9), Num::ZERO);
        let mut weapons = vec![cannon(Num::TWO)];
        apply_effect(&Effect::ArmorRating { amount: 8.0, mode: Evaluation::Additive }, &mut health, &mut armor, &mut speed, &mut weapons, &mut regen);
        assert_eq!(armor.rating, 11);
        let other = Effect::RateOfFire { weapon: "Gat".into(), change: 0.5, mode: Evaluation::Multiplicative };
        apply_effect(&other, &mut health, &mut armor, &mut speed, &mut weapons, &mut regen);
        assert_eq!(weapons[0].stats.rate_of_fire, Num::int(2), "only the named weapon changes");
        apply_effect(
            &Effect::MovementRate { amount: 0.0, mode: Evaluation::FinalOverride },
            &mut health,
            &mut armor,
            &mut speed,
            &mut weapons,
            &mut regen,
        );
        assert_eq!(speed, Num::ZERO);
    }

    #[test]
    fn multiplied_damage_rounds_to_whole_points() {
        let (mut health, mut armor, mut speed, mut regen) =
            (Health { hp: Num::int(100), max: Num::int(100) }, Armor::default(), Num::int(9), Num::ZERO);
        let mut weapons = vec![cannon(Num::TWO)];
        let effects = [
            Effect::DamageRating { weapon: "Cannon".into(), amount: 1.5, mode: Evaluation::Multiplicative },
            Effect::RateOfFire { weapon: String::new(), change: 0.5, mode: Evaluation::Multiplicative },
        ];
        for effect in &effects {
            apply_effect(effect, &mut health, &mut armor, &mut speed, &mut weapons, &mut regen);
        }
        assert_eq!(weapons[0].stats.damage, Num::int(128), "85 × 1.5 = 127.5");
        assert_eq!(weapons[0].stats.rate_of_fire, Num::ONE);
    }
}

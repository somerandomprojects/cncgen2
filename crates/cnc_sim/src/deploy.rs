//! Forward deploy (`RtsForwardDeployComponentData`, the APA light caster aircraft): the aircraft
//! drops one of its listed squads where it hovers. A drop costs the squad's price and the
//! component's `ManaCost` from the aircraft's ability energy (`RtsUnitAbilityCasterData`:
//! `MaxMana`, `ManaRegenPerSec`), holds the aircraft in place for `DeployTime` seconds, then sets
//! the squad down underneath. The data's deploy toggle (`Enabled`, off at start) is folded into
//! the order: ordering a drop puts the aircraft into deploy mode for its duration.

use bevy::prelude::*;

use crate::num::{Num, Vec3n, n};
use crate::pose::{Pose, rotate_y};

use super::models::Models;
use super::production::{Credits, cost};
use super::units::{MoveTarget, PlayerId, Unit, spawn_unit};
use super::{DT, GameData, Nav, Step};

/// Ability energy.
#[derive(Component)]
pub struct Mana {
    pub value: Num,
    pub max: Num,
    pub regen: Num,
}

/// A unit that can forward-deploy squads, and the drop in progress.
#[derive(Component, Default)]
pub struct Deployer {
    pub pending: Option<(String, Num)>,
}

/// Order a forward-deploy drop of `squad`.
#[derive(Message)]
pub struct Deploy {
    pub unit: Entity,
    pub squad: String,
}

pub fn plugin(app: &mut App) {
    app.add_message::<Deploy>().add_systems(FixedUpdate, (track, regen, order, drop_squads).chain().in_set(Step::Combat));
}

/// Whether a drop can start now.
pub fn can_deploy(mana: Num, mana_cost: Num, credits: i64, price: i64, busy: bool) -> bool {
    !busy && mana >= mana_cost && credits >= price
}

fn track(mut commands: Commands, data: Res<GameData>, units: Query<(Entity, &Unit), (Added<Unit>, Without<Mana>)>) {
    for (e, unit) in &units {
        let Some(def) = data.catalog.unit(&unit.def) else { continue };
        if let Some(m) = &def.mana {
            // Casters start charged, as freshly built units do in the original.
            commands.entity(e).insert(Mana { value: n(m.max), max: n(m.max), regen: n(m.regen) });
        }
        if def.forward_deploy.is_some() {
            commands.entity(e).insert(Deployer::default());
        }
    }
}

fn regen(mut mana: Query<&mut Mana>) {
    for mut m in &mut mana {
        m.value = (m.value + m.regen * DT).min(m.max);
    }
}

fn order(
    mut orders: MessageReader<Deploy>,
    data: Res<GameData>,
    mut credits: ResMut<Credits>,
    mut units: Query<(&Unit, &PlayerId, &mut Mana, &mut Deployer, &mut MoveTarget)>,
) {
    for order in orders.read() {
        let Ok((unit, team, mut mana, mut deployer, mut mv)) = units.get_mut(order.unit) else { continue };
        let Some(fd) = data.catalog.unit(&unit.def).and_then(|d| d.forward_deploy.as_ref()) else { continue };
        if !fd.units.contains(&order.squad) {
            continue;
        }
        let price = cost(&data, &order.squad);
        let funds = &mut credits.0[team.index()];
        if !can_deploy(mana.value, n(fd.mana_cost), *funds, price, deployer.pending.is_some()) {
            continue;
        }
        *funds -= price;
        mana.value -= n(fd.mana_cost);
        deployer.pending = Some((order.squad.clone(), n(fd.deploy_time).max(Num::ZERO)));
        mv.0 = None;
    }
}

/// Holds deploying aircraft still and sets each squad down when its time is up.
#[allow(clippy::too_many_arguments)]
fn drop_squads(
    mut commands: Commands,
    data: Res<GameData>,
    mut nav: ResMut<Nav>,
    mut models: ResMut<Models>,
    mut ids: ResMut<crate::SimIds>,
    mut deployers: Query<(&crate::SimId, &Pose, &PlayerId, &mut Deployer, &mut MoveTarget)>,
) {
    for (_, tf, &team, mut deployer, mut mv) in deployers.iter_mut().sort::<&crate::SimId>() {
        let Some((squad, left)) = deployer.pending.as_mut() else { continue };
        mv.0 = None;
        *left -= DT;
        if *left > Num::ZERO {
            continue;
        }
        let squad = std::mem::take(squad);
        deployer.pending = None;
        let Some(def) = data.catalog.unit(&squad) else { continue };
        let centre = data.ground_n(tf.pos.xz());
        info!("{team:?} forward-deployed {}", squad.rsplit('/').next().unwrap_or(&squad));
        let members: Vec<_> = if def.squad.is_empty() {
            vec![(def, Vec3n::ZERO)]
        } else {
            def.squad.iter().filter_map(|m| Some((data.catalog.unit(&m.unit)?, Vec3n::from_vec3(m.offset)))).collect()
        };
        for (member, offset) in members {
            let at = data.ground_n((centre + rotate_y(offset, tf.yaw)).xz());
            spawn_unit(&mut commands, &data, &mut nav, &mut models, &mut ids, member, team, Pose::at(at).with_yaw(tf.yaw));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_drop_needs_mana_money_and_a_free_aircraft() {
        // The caster aircraft: 100 mana, 40 per drop.
        let (full, cost) = (Num::int(100), Num::int(40));
        assert!(can_deploy(full, cost, 1000, 600, false));
        assert!(!can_deploy(Num::int(39), cost, 1000, 600, false), "not enough mana");
        assert!(!can_deploy(full, cost, 500, 600, false), "not enough money");
        assert!(!can_deploy(full, cost, 1000, 600, true), "one drop at a time");
    }
}

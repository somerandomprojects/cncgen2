//! Research and upgrades. Structures research upgrades from their `ResearchableUpgrades` in the
//! same queue as units; finished research is either the player's (`Global`) or the structure's
//! own (`Self`). Each unit that lists the upgrade then gets what its blueprint wires to it:
//! weapons switched on or off, model parts shown or hidden, add-on models, and the ability it
//! unlocks. Passive abilities carry no numbers in this build's data, so for most global upgrades
//! (armour, damage) the unlock is recorded but changes no stat.

use bevy::prelude::*;

use super::models::AddOns;
use super::players::SLOTS;
use super::production::{Credits, MAX_QUEUE, Producer, ResearchDone, research_entry};
use super::units::{PlayerId, Unit, WeaponSlot, Weapons};
use super::{GameData, Step};
use crate::blueprint::{ResearchEntry, UnitCatalog};

/// A request to research `upgrade` at a structure.
#[derive(Message)]
pub struct Research {
    pub producer: Entity,
    pub upgrade: String,
}

/// `Global` upgrades each side has researched.
#[derive(Resource, Default)]
pub struct Researched(pub [Vec<String>; SLOTS]);

impl Researched {
    pub fn has(&self, team: PlayerId, upgrade: &str) -> bool {
        self.0[team.index()].iter().any(|u| u == upgrade)
    }
}

/// `Self` upgrades researched at this structure.
#[derive(Component, Default)]
pub struct StructureUpgrades(pub Vec<String>);

/// Upgrades already applied to this unit, and what they unlocked.
#[derive(Component, Default)]
pub struct Upgraded {
    pub applied: Vec<String>,
    pub abilities: Vec<String>,
    /// Model parts (`Upgrade01`...) currently shown.
    pub parts: Vec<String>,
}

/// Where a research button stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResearchState {
    Available,
    Queued,
    Researched,
    /// Waits for the structure's own upgrade.
    Locked,
    /// A mutually exclusive choice was made (or is queued).
    Excluded,
}

/// State of a research entry, given what's researched and queued in its scope (the player's for
/// `Global` entries, the structure's for `Self` ones) and whether the structure's tier is unlocked.
pub fn research_state(entry: &ResearchEntry, researched: &[String], queued: &[String], tier: bool) -> ResearchState {
    let has = |list: &[String], u: &str| list.iter().any(|x| x == u);
    if has(researched, &entry.upgrade) {
        ResearchState::Researched
    } else if has(queued, &entry.upgrade) {
        ResearchState::Queued
    } else if entry.mutually_exclusive.iter().any(|x| has(researched, x) || has(queued, x)) {
        ResearchState::Excluded
    } else if !entry.unlocked && !tier {
        ResearchState::Locked
    } else {
        ResearchState::Available
    }
}

/// Whether a structure's locked build and research entries are open: one of its researched `Self`
/// upgrades advances its upgrade stage (GLA barracks and war factory tier 2). The data marks the
/// entries locked but names no unlock rule; this is the evident one.
pub fn tier_unlocked(catalog: &UnitCatalog, structure: &str, upgrades: &[String]) -> bool {
    catalog.unit(structure).is_some_and(|d| d.unit_upgrades.iter().any(|u| u.structure_stage && upgrades.contains(&u.upgrade)))
}

/// What's researched and queued in the scope of `entry` at a structure: the side's for `Global`
/// entries, the structure's own for `Self` ones.
pub fn scope(
    entry: &ResearchEntry,
    team: PlayerId,
    researched: &Researched,
    own: Option<&StructureUpgrades>,
    queue: &[String],
    side_queues: &[String],
) -> (Vec<String>, Vec<String>) {
    if entry.target == "Self" {
        (own.map(|o| o.0.clone()).unwrap_or_default(), queue.to_vec())
    } else {
        (researched.0[team.index()].clone(), side_queues.to_vec())
    }
}

/// Everything queued at a side's structures.
pub fn side_queues<'a>(team: PlayerId, producers: impl Iterator<Item = (&'a Producer, &'a PlayerId)>) -> Vec<String> {
    producers.filter(|(_, t)| **t == team).flat_map(|(p, _)| p.queue.iter().cloned()).collect()
}

pub fn plugin(app: &mut App) {
    app.init_resource::<Researched>()
        .add_message::<Research>()
        .add_systems(FixedUpdate, (research, finish_research, apply_upgrades).chain().in_set(Step::Combat));
}

/// Validates a research request against [`research_state`] and the side's credits, then queues it.
fn research(
    mut requests: MessageReader<Research>,
    mut credits: ResMut<Credits>,
    data: Res<GameData>,
    researched: Res<Researched>,
    mut producers: Query<(&mut Producer, &PlayerId, Option<&StructureUpgrades>)>,
) {
    for req in requests.read() {
        let Ok((producer, &team, own)) = producers.get(req.producer) else { continue };
        let Some(entry) = research_entry(&data, &producer.def, &req.upgrade) else { continue };
        let side = side_queues(team, producers.iter().map(|(p, t, _)| (p, t)));
        let (done, queued) = scope(entry, team, &researched, own, &producer.queue, &side);
        let tier = own.is_some_and(|o| tier_unlocked(&data.catalog, &producer.def, &o.0));
        let price = entry.cost.gold;
        if research_state(entry, &done, &queued, tier) != ResearchState::Available
            || producer.queue.len() >= MAX_QUEUE
            || credits.0[team.index()] < price
        {
            continue;
        }
        let Ok((mut producer, ..)) = producers.get_mut(req.producer) else { continue };
        credits.0[team.index()] -= price;
        producer.queue.push(req.upgrade.clone());
    }
}

fn finish_research(
    mut commands: Commands,
    mut done: MessageReader<ResearchDone>,
    data: Res<GameData>,
    mut researched: ResMut<Researched>,
    mut producers: Query<(&Producer, Option<&mut StructureUpgrades>)>,
) {
    for ResearchDone { producer, team, upgrade } in done.read() {
        let Ok((p, own)) = producers.get_mut(*producer) else { continue };
        let Some(entry) = research_entry(&data, &p.def, upgrade) else { continue };
        info!("{team:?} researched {}", upgrade.rsplit('/').next().unwrap_or(upgrade));
        if entry.target == "Self" {
            match own {
                Some(mut list) => list.0.push(upgrade.clone()),
                None => {
                    commands.entity(*producer).insert(StructureUpgrades(vec![upgrade.clone()]));
                }
            }
        } else if !researched.has(*team, upgrade) {
            researched.0[team.index()].push(upgrade.clone());
        }
    }
}

/// Applies every upgrade that holds for a unit (its side's global ones and, on structures, their
/// own) and that it hasn't had yet; new units pick up the side's upgrades the same way.
#[allow(clippy::too_many_arguments)]
fn apply_upgrades(
    mut commands: Commands,
    data: Res<GameData>,
    researched: Res<Researched>,
    mut units: Query<(Entity, &Unit, &PlayerId, Option<&StructureUpgrades>, Option<&mut Upgraded>, Option<&mut Weapons>, Option<&AddOns>)>,
) {
    for (entity, unit, &team, own, upgraded, weapons, add_ons) in &mut units {
        let Some(def) = data.catalog.unit(&unit.def) else { continue };
        if def.unit_upgrades.is_empty() {
            continue;
        }
        let holds = |u: &str| researched.has(team, u) || own.is_some_and(|o| o.0.iter().any(|x| x == u));
        let applied = upgraded.as_ref().map_or(&[][..], |u| &u.applied[..]);
        let pending: Vec<_> = def.unit_upgrades.iter().filter(|u| holds(&u.upgrade) && !applied.contains(&u.upgrade)).collect();
        if pending.is_empty() {
            continue;
        }
        let mut state = Upgraded::default();
        if let Some(u) = &upgraded {
            state.applied.clone_from(&u.applied);
            state.abilities.clone_from(&u.abilities);
            state.parts.clone_from(&u.parts);
        }
        let mut weapons = weapons;
        let mut added = add_ons.cloned().unwrap_or_default();
        for upgrade in pending {
            state.applied.push(upgrade.upgrade.clone());
            state.abilities.extend(upgrade.ability.clone());
            state.parts.retain(|p| !upgrade.parts_remove.contains(p));
            state.parts.extend(upgrade.parts_add.iter().cloned());
            if let Some(weapons) = weapons.as_deref_mut() {
                weapons.0.retain(|w| !upgrade.disable_weapons.contains(&w.def.name));
                for name in &upgrade.enable_weapons {
                    if weapons.0.iter().any(|w| w.def.name == *name) {
                        continue;
                    }
                    for w in def.weapons.iter().filter(|w| w.name == *name && super::units::auto_fires(w)) {
                        weapons.0.push(WeaponSlot::new(w));
                    }
                }
            }
            // Add-on models (rigged to the structure's skeleton, like its damage states) are the
            // view's to draw.
            added.0.extend(upgrade.attachments.iter().map(|(name, at)| (name.clone(), crate::num::Vec3n::from_vec3(*at))));
        }
        commands.entity(entity).insert(state);
        if !added.0.is_empty() {
            commands.entity(entity).insert(added);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::blueprint::Cost;

    fn entry(upgrade: &str, unlocked: bool, exclusive: &[&str]) -> ResearchEntry {
        ResearchEntry {
            upgrade: upgrade.into(),
            cost: Cost { gold: 300, oil: 0 },
            build_time: 20.0,
            target: "Self".into(),
            unlocked,
            mutually_exclusive: exclusive.iter().map(|s| (*s).into()).collect(),
        }
    }

    #[test]
    fn mutually_exclusive_research_closes_the_other_choice() {
        // The GLA war factory's salvage and toxin upgrades exclude each other.
        let salvage = entry("salvage", true, &["toxin"]);
        let toxin = entry("toxin", true, &["salvage"]);
        assert_eq!(research_state(&salvage, &[], &[], false), ResearchState::Available);
        assert_eq!(research_state(&salvage, &[], &["toxin".into()], false), ResearchState::Excluded, "queued choice excludes");
        assert_eq!(research_state(&salvage, &["toxin".into()], &[], false), ResearchState::Excluded, "researched choice excludes");
        assert_eq!(research_state(&toxin, &["toxin".into()], &[], false), ResearchState::Researched);
        assert_eq!(research_state(&toxin, &[], &["toxin".into()], false), ResearchState::Queued, "no second copy in the queue");
    }

    #[test]
    fn locked_research_opens_with_the_tier() {
        let nitro = entry("nitro", false, &[]);
        assert_eq!(research_state(&nitro, &[], &[], false), ResearchState::Locked);
        assert_eq!(research_state(&nitro, &[], &[], true), ResearchState::Available);
    }
}

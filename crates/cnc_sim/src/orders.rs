//! Player intents as messages, and the context action a right-click on something stands for.
//!
//! Input writes [`Order`]s; each system that owns a kind of behaviour (ground movement here,
//! garrisons, repair, aircraft) reads the ones it understands.

use bevy::prelude::*;

use crate::num::Vec3n;
use crate::pose::Pose;

use super::Step;
use super::air::Jet;
use super::animation::WorkClip;
use super::construction::Constructing;
use super::garrison::{Boarding, Entering};
use super::movement::Ordered;
use super::repair::Repairing;
use super::units::{AttackTarget, ForcedTarget, HoldFire, MoveTarget};

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum OrderKind {
    Move(Vec3n),
    Attack(Entity),
    /// Garrison a structure, board a transport, or (for planes) return to an airfield.
    Enter(Entity),
    Repair(Entity),
    /// Go back to work on an unfinished structure.
    Resume(Entity),
}

/// One unit's order.
#[derive(Message, Debug, Clone, Copy, PartialEq)]
pub struct Order {
    pub unit: Entity,
    pub kind: OrderKind,
}

/// Empty a garrison or transport.
#[derive(Message, Debug, Clone, Copy, PartialEq)]
pub struct Evacuate(pub Entity);

/// What a selected unit can do with things it is ordered onto.
#[derive(Debug, Clone, Default)]
pub struct Abilities {
    /// Room it takes in a garrison, if it can garrison at all.
    pub garrison_size: Option<u32>,
    /// `UnitCategory` names it can repair.
    pub repairs: Vec<String>,
    /// A plane that lands at airfields.
    pub jet: bool,
    pub armed: bool,
    /// A construction unit.
    pub builds: bool,
    /// A harvester, and the resource it gathers.
    pub harvests: Option<String>,
}

/// The thing under the cursor, as far as orders care.
#[derive(Debug, Clone, Default)]
pub struct Target {
    /// The player's or an ally's.
    pub own: bool,
    /// The map's own (the neutral player's): neither attacked nor entered by a right-click.
    pub neutral: bool,
    pub category: Option<String>,
    pub damaged: bool,
    /// Room left in its garrison and whether it lets this unit in, if it is a garrison.
    pub garrison_room: Option<u32>,
    pub garrison_accepts: bool,
    /// An airfield with a parking place for this plane, or its home.
    pub airfield_for_jet: bool,
    /// A structure still under construction, and whether another builder is working on it.
    pub unfinished: bool,
    pub being_built: bool,
    /// The player's own, not an ally's.
    pub ours: bool,
    /// A collector harvesters unload at, and the resource it takes.
    pub collects: Option<String>,
}

/// The order a right-click on `target` gives a unit with `abilities`, in Generals' order of
/// precedence: attack enemies, resume an own unfinished structure nobody is building (Generals'
/// `canResumeConstructionOf`: one builder per site), unload at an own collector (Generals' supply
/// truck docking), repair damaged friendly structures, enter friendly containers, otherwise move
/// there.
pub fn context_order(abilities: &Abilities, target: &Target) -> Option<ContextAction> {
    if target.neutral {
        return None;
    }
    if !target.own {
        return abilities.armed.then_some(ContextAction::Attack);
    }
    if target.unfinished {
        return (abilities.builds && !target.being_built).then_some(ContextAction::Resume);
    }
    if target.ours && abilities.harvests.is_some() && abilities.harvests == target.collects {
        return Some(ContextAction::Deposit);
    }
    if target.damaged && target.category.as_ref().is_some_and(|c| abilities.repairs.contains(c)) {
        return Some(ContextAction::Repair);
    }
    if let Some(size) = abilities.garrison_size
        && target.garrison_accepts
        && target.garrison_room.is_some_and(|room| room >= size)
    {
        return Some(ContextAction::Enter);
    }
    if abilities.jet && target.airfield_for_jet {
        return Some(ContextAction::Enter);
    }
    None
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContextAction {
    Attack,
    Repair,
    /// Resume construction of an unfinished structure.
    Resume,
    Enter,
    /// Work a resource node; harvesters get it from where the click lands (see `economy`).
    Harvest,
    /// Unload at a collector and use it from then on.
    Deposit,
}

pub fn plugin(app: &mut App) {
    app.add_message::<Order>().add_message::<Evacuate>().add_systems(FixedUpdate, apply_moves.in_set(Step::Input));
}

/// Move orders for ground units and helicopters; any order cancels a unit's previous errand,
/// a construction unit's building included (its site stays as far as it got).
/// Only planes act on attack orders; the rest move onto the target and fight it from there.
pub fn apply_moves(
    mut commands: Commands,
    mut orders: MessageReader<Order>,
    mut units: Query<(&mut MoveTarget, &mut AttackTarget, &Pose), Without<Jet>>,
    targets: Query<&Pose>,
    boarding: Query<(), With<Boarding>>,
) {
    for order in orders.read() {
        let Ok((mut mv, mut atk, _)) = units.get_mut(order.unit) else { continue };
        commands.entity(order.unit).remove::<(Entering, Repairing, ForcedTarget, Constructing)>();
        // Called away mid-step into a garrison: it gives up its place.
        if boarding.contains(order.unit) {
            commands.entity(order.unit).remove::<(Boarding, WorkClip, HoldFire)>();
        }
        match order.kind {
            OrderKind::Move(p) => {
                mv.0 = Some(p);
                atk.0 = None;
                commands.entity(order.unit).insert(Ordered(p));
            }
            OrderKind::Attack(target) => {
                mv.0 = targets.get(target).ok().map(|t| t.pos);
                atk.0 = None;
            }
            OrderKind::Enter(_) | OrderKind::Repair(_) | OrderKind::Resume(_) => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rifleman() -> Abilities {
        Abilities { garrison_size: Some(1), armed: true, ..default() }
    }

    fn dozer() -> Abilities {
        // RtsRepairComponentData.CanRepairFilter: the structure categories (values 3, 4, 5, 6, 11).
        Abilities {
            repairs: ["ProductionStructure", "CoreStructure", "TechnologyStructure", "DefenseStructure", "11"].map(String::from).to_vec(),
            ..default()
        }
    }

    fn bunker(room: u32) -> Target {
        Target { own: true, category: Some("DefenseStructure".into()), garrison_room: Some(room), garrison_accepts: true, ..default() }
    }

    #[test]
    fn infantry_garrisons_a_friendly_structure_with_room() {
        assert_eq!(context_order(&rifleman(), &bunker(3)), Some(ContextAction::Enter));
        assert_eq!(context_order(&rifleman(), &bunker(0)), None, "full: just move there");
        let picky = Target { garrison_accepts: false, ..bunker(3) };
        assert_eq!(context_order(&rifleman(), &picky), None, "the garrison's type list leaves it out");
        let bigger = Abilities { garrison_size: Some(2), ..rifleman() };
        assert_eq!(context_order(&bigger, &bunker(1)), None);
        assert_eq!(context_order(&dozer(), &bunker(3)), None, "vehicles don't garrison");
    }

    #[test]
    fn repairers_fix_damaged_friendly_structures_of_their_categories() {
        let damaged = Target { damaged: true, garrison_room: None, ..bunker(0) };
        assert_eq!(context_order(&dozer(), &damaged), Some(ContextAction::Repair));
        assert_eq!(context_order(&dozer(), &Target { damaged: false, ..damaged.clone() }), None, "nothing to repair");
        let tank = Target { own: true, damaged: true, category: Some("MediumArmorVehicle".into()), ..default() };
        assert_eq!(context_order(&dozer(), &tank), None, "not in the repair filter");
        let enemy = Target { own: false, ..damaged };
        assert_eq!(context_order(&dozer(), &enemy), None, "unarmed, so no attack either");
    }

    #[test]
    fn construction_units_resume_own_or_allied_unfinished_structures_nobody_is_building() {
        let builder = Abilities { builds: true, ..dozer() };
        // `own` is the player's or an ally's: Generals lets allies resume each other's sites.
        let site = Target { own: true, category: Some("ProductionStructure".into()), unfinished: true, ..default() };
        assert_eq!(context_order(&builder, &site), Some(ContextAction::Resume));
        assert_eq!(context_order(&builder, &Target { being_built: true, ..site.clone() }), None, "one builder per site");
        assert_eq!(context_order(&builder, &Target { own: false, ..site.clone() }), None, "not an enemy's site");
        assert_eq!(context_order(&builder, &Target { neutral: true, ..site.clone() }), None, "not the map's");
        assert_eq!(context_order(&rifleman(), &site), None, "only construction units build");
        let finished = Target { unfinished: false, damaged: true, ..site };
        assert_eq!(context_order(&builder, &finished), Some(ContextAction::Repair));
    }

    #[test]
    fn harvesters_unload_at_their_own_collectors_of_what_they_carry() {
        let harvester = Abilities { harvests: Some("Gold".into()), ..default() };
        let depot = Target { own: true, ours: true, category: Some("CoreStructure".into()), collects: Some("Gold".into()), ..default() };
        assert_eq!(context_order(&harvester, &depot), Some(ContextAction::Deposit));
        assert_eq!(context_order(&harvester, &Target { ours: false, ..depot.clone() }), None, "an ally's: just move there");
        assert_eq!(context_order(&harvester, &Target { collects: Some("Oil".into()), ..depot.clone() }), None, "another resource");
        assert_eq!(context_order(&harvester, &Target { unfinished: true, ..depot.clone() }), None, "still being built");
        assert_eq!(context_order(&rifleman(), &depot), None, "only harvesters unload");
        assert_eq!(context_order(&harvester, &Target { collects: None, ..depot }), None, "not a collector");
    }

    #[test]
    fn the_maps_own_objects_are_neither_attacked_nor_entered() {
        let prop = Target { neutral: true, damaged: true, ..bunker(3) };
        assert_eq!(context_order(&rifleman(), &prop), None);
        assert_eq!(context_order(&rifleman(), &Target { own: false, ..prop.clone() }), None);
        assert_eq!(context_order(&dozer(), &prop), None);
    }

    #[test]
    fn enemies_are_attacked_and_planes_land_at_their_airfields() {
        let enemy = Target { own: false, ..default() };
        assert_eq!(context_order(&rifleman(), &enemy), Some(ContextAction::Attack));
        let plane = Abilities { jet: true, armed: true, ..default() };
        let airfield = Target { own: true, category: Some("ProductionStructure".into()), airfield_for_jet: true, ..default() };
        assert_eq!(context_order(&plane, &airfield), Some(ContextAction::Enter));
        assert_eq!(context_order(&rifleman(), &airfield), None);
    }
}

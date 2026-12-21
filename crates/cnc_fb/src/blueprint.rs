//! Typed unit/structure definitions and faction build lists, read from the game's EBX blueprints
//! (`_rts/art/**/<unit>`) and `staticdata/` (blueprint collections, generals).
//!
//! Values are the game's own: metres and seconds unless noted. Positions are converted to Bevy
//! space ([`crate::space`]), matching `fbassets`.

use std::collections::{BTreeMap, HashMap};

use anyhow::{Context, Result};
use bevy::math::Vec3;
use serde::de::DeserializeOwned;

use crate::ebx::{self, Ebx, Ref};
use crate::fb::{Archive, Guid};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, serde::Serialize, serde::Deserialize)]
pub enum Faction {
    Any,
    Usa,
    /// Asia-Pacific Alliance.
    Apa,
    /// European Union (`FactionESC` in the data).
    Eu,
    Gla,
}

impl Faction {
    fn from_id(id: i64) -> Option<Faction> {
        Some(match id {
            0 => Faction::Any,
            1 => Faction::Usa,
            2 => Faction::Apa,
            3 => Faction::Eu,
            4 => Faction::Gla,
            _ => return None,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub enum UnitKind {
    Vehicle,
    Aircraft,
    Infantry,
    Squad,
    Structure,
    Projectile,
    /// Breakable props and other blueprints.
    #[default]
    Other,
}

#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct Cost {
    pub gold: i64,
    pub oil: i64,
}

#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct Armor {
    pub rating: i64,
    /// `WeaponTarget_*` class this unit counts as for targeting (prefix stripped).
    pub target_type: String,
    /// `DamageType_*` values (prefix stripped) that get a weapon's bonus damage against this unit.
    pub vulnerabilities: Vec<String>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct Awareness {
    /// Vision range.
    pub range: f32,
    pub aggro_range: f32,
    pub leash_range: f32,
    pub stealth_detection_range: f32,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct Movement {
    /// m/s.
    pub speed: f32,
    /// As stored (`TurnRate`); probably radians/s.
    pub turn_rate: f32,
    pub turn_in_place_threshold_deg: f32,
    pub acceleration: String,
    pub acceleration_factor: f32,
    /// Collision/footprint radius in metres.
    pub radius: f32,
    pub locomotion: String,
    pub crusher: String,
    pub air_ceiling: f32,
    pub pathfinding_type: Option<String>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct Turret {
    pub yaw_speed_deg: f32,
    pub yaw_min_deg: f32,
    pub yaw_max_deg: f32,
    pub pitch_speed_deg: f32,
    pub pitch_min_deg: f32,
    pub pitch_max_deg: f32,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct DamageBonus {
    pub damage_type: String,
    /// Percent bonus against targets vulnerable to `damage_type`.
    pub bonus_percent: i64,
}

#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct WeaponDef {
    pub name: String,
    /// `false` when every weapon component carrying it starts disabled (`Enabled`), or the spec
    /// has a `DisabledCount`; an upgrade's `Enable` event turns it on.
    pub enabled: bool,
    pub display_name_key: Option<String>,
    pub range: f32,
    pub min_range: f32,
    /// Fraction of `range`.
    pub optimal_range: f32,
    pub damage: i64,
    /// Seconds between shots.
    pub rate_of_fire: f32,
    pub first_shot_delay: f32,
    pub damage_delay: f32,
    pub bonuses: Vec<DamageBonus>,
    /// `WeaponTarget_*` it may engage (prefix stripped).
    pub target: String,
    pub direct_damage: bool,
    pub drive_by: bool,
    pub suicidal: bool,
    /// From the matching `RtsWeaponData` shot config, when present.
    pub projectile_speed: Option<f32>,
    pub hit_rate: Option<i64>,
    /// Weapon component mount point, Bevy space.
    pub mount: Option<Vec3>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct Power {
    pub produced: i64,
    pub used: i64,
}

/// `RtsResourceHarvesterComponentData`: a unit that carries resources from a resource node to a
/// collector. Rates are resources per second, times in seconds.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Harvester {
    /// `CreditType_*` (prefix stripped), e.g. `Gold`.
    pub resource: String,
    /// Load carried per trip.
    pub capacity: i64,
    /// Harvest points of a node the unit occupies while gathering.
    pub harvest_point_cost: i64,
    pub harvest_engage: f32,
    pub harvest_rate: f32,
    pub harvest_disengage: f32,
    pub deposit_engage: f32,
    pub deposit_rate: f32,
    pub deposit_disengage: f32,
}

/// `RtsResourceCollectorComponentData`: a structure harvesters unload at (supply center).
/// Points are relative to the structure, Bevy space.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct Collector {
    pub resource: String,
    pub deposit_point: Vec3,
    pub wait_point: Vec3,
    pub wait_distance: f32,
    /// Blueprints allowed to unload here.
    pub depositors: Vec<String>,
    pub ideal_harvesters: i64,
}

/// `RtsResourceDistributorComponentData`: a structure paying its owner a fixed amount every
/// period until its supply runs out (oil derrick).
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Distributor {
    pub resource: String,
    pub max_resources: i64,
    /// Seconds between payments.
    pub period: f32,
    pub amount: i64,
    pub autostart: bool,
}

/// `RtsHarvestableResourceComponentData`: a map resource node harvesters gather from.
/// Points are relative to the node, Bevy space.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct Harvestable {
    pub resource: String,
    pub max_resources: i64,
    pub harvest_points: Vec<Vec3>,
    pub wait_point: Vec3,
    pub wait_distance: f32,
}

/// A superweapon structure (`RtsSuperWeaponComponentData` with its structure controller).
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct Superweapon {
    /// Player ability the finished structure enables (`AbilityToUnlock`), as an EBX name.
    pub ability: Option<String>,
    /// Seconds (`FireSuperWeaponThresholdMs`, or the Scud Storm's `FireMissileThresholdMs`).
    pub fire_threshold: f32,
    /// Scud Storm: seconds its missile-loading animation is played over (`AnimationLoadTimeMs`).
    pub load_time: Option<f32>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct BuildEntry {
    pub product: String,
    /// `false` entries start locked; see [`UnitCatalog::build_options`].
    pub unlocked: bool,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ResearchEntry {
    pub upgrade: String,
    pub cost: Cost,
    pub build_time: f32,
    /// `Global` or `Self`.
    pub target: String,
    pub unlocked: bool,
    pub mutually_exclusive: Vec<String>,
}

#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct Production {
    pub build_list: Vec<BuildEntry>,
    pub research: Vec<ResearchEntry>,
    pub max_queue: i64,
    /// Bevy space, relative to the producer.
    pub spawn_point: Option<Vec3>,
    /// `ExclusiveProductionItems`: spots that each hold one produced unit of the listed types
    /// for as long as it lives, e.g. an airfield's parking places.
    pub exclusive: Vec<ExclusiveSlot>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ExclusiveSlot {
    /// Bevy space, relative to the producer.
    pub spawn_point: Vec3,
    /// Blueprints the slot takes.
    pub types: Vec<String>,
    pub kill_occupier_on_producer_death: bool,
}

/// `RtsAmmoComponentData`: a magazine shared by the listed weapons.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct AmmoDef {
    pub shots: u32,
    /// Seconds to load one shot back.
    pub reload_per_shot: f32,
    /// The weapons may not fire again until the magazine is full.
    pub disable_until_full: bool,
    /// Weapon spec names that draw on the magazine.
    pub weapons: Vec<String>,
}

/// `RtsRepairComponentData`: repairs friendly units of the listed categories in ticks.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct RepairDef {
    /// `UnitCategory` names (prefix stripped) it can repair.
    pub categories: Vec<String>,
    /// Metres between the repairer and its target's edge.
    pub max_distance: f32,
    pub min_distance: f32,
    /// Seconds between ticks.
    pub interval: f32,
    pub amount_per_tick: f32,
}

/// One `RtsGarrisonFireComponentData`: a window occupants shoot from.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct FirePoint {
    /// Bevy space, relative to the structure.
    pub position: Vec3,
    /// Horizontal facing, Bevy space.
    pub forward: Vec3,
    pub field_of_view_deg: f32,
}

/// `RtsGarrisonComponentData` with its attack range bonus and fire points.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct GarrisonDef {
    /// Off for containers some later upgrade would switch on (the harvester's, the heavy
    /// cannon tank's); those take nobody in.
    pub enabled: bool,
    /// Total `Size` of the occupants it holds.
    pub capacity: u32,
    pub can_attack: bool,
    /// Occupants die with the structure.
    pub die_with_garrison: bool,
    /// How far from the structure occupants are put when they leave.
    pub rally_distance: f32,
    /// Entry tolerance around the garrison point, metres.
    pub point_error: f32,
    /// Entry point, Bevy space, relative to the structure.
    pub point: Vec3,
    pub include_all: bool,
    pub include_infantry: bool,
    /// `UnitCategory` names that may enter besides infantry.
    pub included_categories: Vec<String>,
    /// When non-empty, only these blueprints may enter.
    pub entity_types: Vec<String>,
    pub excluded_entity_types: Vec<String>,
    /// Added to occupants' weapon range.
    pub range_bonus: f32,
    pub fire_points: Vec<FirePoint>,
}

/// How an applier's amount combines with the base value (`EvaluationType_*`).
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum Evaluation {
    Additive,
    Multiplicative,
    FinalOverride,
}

impl Evaluation {
    fn from_name(name: &str) -> Evaluation {
        match name {
            "EvaluationType_Multiplicative" => Evaluation::Multiplicative,
            "EvaluationType_FinalOverride" => Evaluation::FinalOverride,
            _ => Evaluation::Additive,
        }
    }

    pub fn apply(self, base: f32, amount: f32) -> f32 {
        match self {
            Evaluation::Additive => base + amount,
            Evaluation::Multiplicative => base * amount,
            Evaluation::FinalOverride => amount,
        }
    }
}

/// A permanent or timed effect on a unit (`Rts*Applier`). Only the kinds that veterancy and
/// upgrades use are spelled out.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum Effect {
    /// Added to maximum health (`RtsMaxHealthChangeApplier`).
    MaxHealth(f32),
    /// Health per second while the unit is neither moving nor attacking.
    RegenWhenIdle(f32),
    /// Seconds between shots; `weapon` empty means every weapon.
    RateOfFire {
        weapon: String,
        change: f32,
        mode: Evaluation,
    },
    ArmorRating {
        amount: f32,
        mode: Evaluation,
    },
    /// `DamageRating` of `weapon` (empty: every weapon).
    DamageRating {
        weapon: String,
        amount: f32,
        mode: Evaluation,
    },
    MovementRate {
        amount: f32,
        mode: Evaluation,
    },
    /// Any other applier class, kept by name.
    Other(String),
}

/// One veterancy level: the experience it needs and what reaching it grants.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct VeterancyLevel {
    pub experience: i64,
    pub effects: Vec<Effect>,
}

/// What researching `upgrade` does to a unit or structure that lists it (`RtsUnitUpgradeData`,
/// plus the blueprint's event connections fired by its `Unlocked` event).
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct UnitUpgrade {
    pub upgrade: String,
    /// Ability asset the upgrade unlocks on this unit.
    pub ability: Option<String>,
    /// Model parts (`Upgrade01`...) shown or hidden.
    pub parts_add: Vec<String>,
    pub parts_remove: Vec<String>,
    /// Weapon names enabled or disabled.
    pub enable_weapons: Vec<String>,
    pub disable_weapons: Vec<String>,
    /// Blueprints spawned onto the unit (structure add-ons), with their offsets in Bevy space.
    pub attachments: Vec<(String, Vec3)>,
    /// Replacement squad roster.
    pub squad: Vec<SquadMember>,
    /// Advances the structure to its next upgrade stage (`RtsStructureUpgradeControllerData`).
    pub structure_stage: bool,
}

/// Name, description and icon of an upgrade (`RtsUpgrade`).
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct UpgradeDef {
    pub id: String,
    pub display_name_key: Option<String>,
    pub description_key: Option<String>,
    pub notes_key: Option<String>,
    pub button_icon: Option<String>,
}

/// GLA tunnel access (`RtsTunnelAccessComponentData`).
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct TunnelAccess {
    /// Where units go in and come out, relative to the structure, Bevy space.
    pub garrison_point: Vec3,
    /// How close to the garrison point counts as there, m.
    pub garrison_point_error: f32,
    /// Exiting units move this far out from the garrison point, m.
    pub rally_distance: f32,
}

/// Units an aircraft can drop where it hovers (`RtsForwardDeployComponentData`).
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ForwardDeploy {
    /// Whether deploy mode starts on.
    pub enabled: bool,
    pub mana_cost: f32,
    /// Seconds.
    pub deploy_time: f32,
    pub units: Vec<String>,
}

/// Ability energy (`RtsUnitAbilityCasterData`).
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct Mana {
    pub max: f32,
    pub regen: f32,
}

/// A breakable map prop or wall (`RtsBreakableModelBlueprint`, `RtsServerDestructiblePropData`).
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct Destructible {
    /// `HeavyCrushable` etc. (prefix stripped); `None` when it can't be crushed.
    pub crushable: Option<String>,
    /// Destroyed when a structure is placed over it.
    pub crush_on_placement: bool,
    /// Debris-cluster blueprints its destroyed state spawns.
    pub debris: Vec<String>,
}

/// The blast a unit's death sets off (`ExplosionEntityData`).
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct Blast {
    pub effect: Option<String>,
    pub damage: f32,
    /// Full damage inside this radius, falling off to nothing at `radius`.
    pub inner_radius: f32,
    pub radius: f32,
}

/// An effect a unit's destruction plays: an explosion's `DetonationEffect` or an effect blueprint
/// placed as a reference object, among the objects of its final health state
/// (`HealthStateData` at `Health` 0, or a structure's `BreakablePartComponentData` at
/// `HealthPercentage` 100), at the scale it was authored for.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct DeathEffect {
    pub effect: String,
    /// Where on the unit, its frame, Bevy space.
    pub offset: Vec3,
}

/// `RtsBoneMaterialComponentData`: bones whose surface effect comes from the material grid, the
/// component's material against the ground's (or its own `Effect`), while the unit moves.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct BoneMaterial {
    pub material: Option<crate::materials::Material>,
    pub effect: Option<String>,
    pub bones: Vec<String>,
}

/// One box of a structure's build-grid footprint, metres.
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct GridVolume {
    pub half_extents: Vec3,
    pub offset: Vec3,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct SquadMember {
    pub unit: String,
    pub leader: bool,
    /// Formation offset, Bevy space.
    pub offset: Vec3,
}

/// How a blueprint binds into the animation package (`RtsAntAnimatableComponentData`): asset ids
/// in `MASTER_PACKAGE`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub struct AnimBinding {
    /// `Animatable.Actor`: the `ActorAsset` whose config names the unit's proxy bank.
    pub actor: u32,
    /// `RootController`: the state flow every unit of its kind runs (`Infantry_TopNode_SF`).
    pub root: u32,
}

#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct UnitDef {
    /// Blueprint EBX name, e.g. `_rts/art/_gla/gu_mediumcannontank/gu_mediumcannontank`.
    pub id: String,
    pub unit_id: Option<i64>,
    pub blueprint_type: String,
    pub kind: UnitKind,
    pub faction: Option<Faction>,
    /// Localisation keys.
    pub display_name_key: Option<String>,
    pub description_key: Option<String>,
    /// UI image names (`UTFWinAssets/images`).
    pub build_button: Option<String>,
    pub portrait: Option<String>,
    /// Enum names with their type prefix stripped, e.g. `MediumArmorVehicle`, `Tank`, `Ground`.
    pub category: Option<String>,
    pub unit_type: Option<String>,
    pub movement_domain: Option<String>,
    /// Mesh res name, and the `<path>` such that `<path>_mesh` exists (for `fbassets`/`anim`).
    pub mesh: Option<String>,
    pub art_path: Option<String>,
    pub max_health: Option<f32>,
    pub cost: Cost,
    /// Seconds.
    pub build_time: Option<f32>,
    pub experience_on_death: Option<i64>,
    pub armor: Option<Armor>,
    pub awareness: Option<Awareness>,
    pub movement: Option<Movement>,
    pub turret: Option<Turret>,
    pub weapons: Vec<WeaponDef>,
    pub power: Option<Power>,
    pub superweapon: Option<Superweapon>,
    pub production: Option<Production>,
    pub sell_refund: Option<f32>,
    /// `RtsBuildGridLayoutComponentData.BuildGridVolumes`: the boxes of build-grid cells the
    /// structure covers, Bevy space relative to it.
    pub footprint: Vec<GridVolume>,
    pub squad: Vec<SquadMember>,
    pub upgrades: Vec<String>,
    pub abilities: Vec<String>,
    /// Veterancy levels in order; the first is the first rank above none.
    pub veterancy: Vec<VeterancyLevel>,
    pub unit_upgrades: Vec<UnitUpgrade>,
    pub tunnel: Option<TunnelAccess>,
    pub forward_deploy: Option<ForwardDeploy>,
    pub mana: Option<Mana>,
    pub destructible: Option<Destructible>,
    /// Seconds a husk stays (`RtsDeathBehaviorData.DecayTime`).
    pub decay_time: Option<f32>,
    pub blast: Option<Blast>,
    /// Enemy player powers can't target within this distance (`RtsPlayerPowerExclusionData`), m.
    pub power_exclusion_range: Option<f32>,
    /// Blueprints whose production list (or a general's custom unit) produces this unit.
    pub built_by: Vec<String>,
    /// Gameplay component classes present in the blueprint but not mapped above.
    pub unmapped: Vec<String>,
    /// Shared master skeleton (`*_mskl`) the blueprint animates with, e.g. GLA rebels use the EU
    /// rifleman's rig; its folder holds the matching `*_skl`.
    pub master_skeleton: Option<String>,
    pub anim: Option<AnimBinding>,
    /// Effect (`EffectBlueprint`) of the blueprint's first explosion, and its blast radius in
    /// metres (what a breakable prop plays when it breaks).
    pub death_effect: Option<(String, f32)>,
    /// What the unit's destruction plays.
    pub death_effects: Vec<DeathEffect>,
    /// The physics material of the unit's body (`MaterialPair` of its entity).
    pub material: Option<crate::materials::Material>,
    pub bone_materials: Vec<BoneMaterial>,
    pub ammo: Option<AmmoDef>,
    pub repair: Option<RepairDef>,
    pub garrison: Option<GarrisonDef>,
    /// `RtsGarrisonableComponentData.Size`: room it takes in a garrison.
    pub garrison_size: Option<u32>,
    /// A fixed-wing aircraft (`RtsFixedWingAircraftComponentData`): it lands at an airfield.
    pub fixed_wing: bool,
    /// An airfield (`RtsFixedWingAircraftControllerComponentData`) whose exclusive production
    /// slots are its parking places.
    pub airfield: bool,
    /// `FlyingMovementData.MaxBankAngle`, degrees.
    pub max_bank_deg: Option<f32>,
    /// `RtsRallyPointSystemComponentData.NaturalRallyPoint` (when it has one), Bevy space,
    /// relative to the structure: where its products head first.
    pub natural_rally: Option<Vec3>,
    /// `RtsRallyPointSystemComponentData.UserDefinedRallyPoint` (when it has one), Bevy space,
    /// relative to the structure: the rally point it starts with, until the player sets one.
    pub user_rally: Option<Vec3>,
    /// `RtsWaitPointLocatorData`: where units queue for the structure (only supply centers have
    /// one), relative to it in Bevy space, and the area's half-size (its transform's scale).
    pub wait_point: Option<(Vec3, f32)>,
    pub harvester: Option<Harvester>,
    pub collector: Option<Collector>,
    pub distributor: Option<Distributor>,
    pub harvestable: Option<Harvestable>,
    /// `RtsOilZoneComponentData`: oil a well holds for the derrick built on it.
    pub oil_supply: Option<i64>,
    /// `RtsBuiltOnExistingStructureComponentData`: placed on top of another structure (a derrick on an oil well).
    pub built_on_existing: bool,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct CustomUnit {
    pub factory: String,
    pub produced: String,
    pub replaced: Option<String>,
    pub unlocked: bool,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct GeneralDef {
    pub id: String,
    pub server_name: Option<String>,
    pub faction: Option<Faction>,
    pub powers: Vec<String>,
    /// Per-general production changes on top of the faction's factories.
    pub custom_units: Vec<CustomUnit>,
    pub icon: Option<String>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct FactionDef {
    pub faction: Faction,
    pub collection: String,
    pub units: Vec<String>,
    pub player_powers: Vec<String>,
    /// `RtsStructurePowerPenalty` of the faction's player data: percent added to build times
    /// while the player's power is low.
    pub low_power_build_time_increase: Option<i64>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct BuildOption {
    pub unit: String,
    pub unlocked: bool,
    /// Added or swapped in by the general.
    pub from_general: bool,
}

#[derive(Default, serde::Serialize, serde::Deserialize)]
pub struct UnitCatalog {
    pub units: BTreeMap<String, UnitDef>,
    /// Every upgrade some structure can research.
    pub upgrades: BTreeMap<String, UpgradeDef>,
    /// Map objects with an economy role (resource nodes, oil wells), by blueprint id; also in `units`.
    pub neutral: Vec<String>,
    pub factions: Vec<FactionDef>,
    pub generals: Vec<GeneralDef>,
}

/// Maps EBX file GUIDs to asset names so cross-file references can be followed.
#[derive(Clone)]
pub struct NameIndex {
    names: HashMap<Guid, String>,
}

impl NameIndex {
    /// Reads every EBX header under the given prefixes.
    pub fn build(archive: &Archive, prefixes: &[&str]) -> Result<Self> {
        let mut names = HashMap::new();
        for name in archive.ebx.keys().filter(|n| prefixes.iter().any(|p| n.starts_with(p))) {
            let data = archive.read_ebx(name)?;
            names.insert(ebx::file_guid(&data)?, name.clone());
        }
        Ok(NameIndex { names })
    }

    pub fn get(&self, guid: &Guid) -> Option<&str> {
        self.names.get(guid).map(String::as_str)
    }
}

const FACTION_COLLECTIONS: [&str; 3] =
    ["staticdata/staticblueprintcollectionapa", "staticdata/staticblueprintcollectioneu", "staticdata/staticblueprintcollectiongla"];

/// Raw EBX shapes. Field names follow the game's classes; only what the catalog uses is declared.
mod raw {
    use serde::Deserialize;

    use crate::ebx::Ref;

    #[derive(Deserialize, Default, Clone, Copy)]
    #[serde(default)]
    pub struct Vec3 {
        pub x: f32,
        pub y: f32,
        pub z: f32,
    }

    impl Vec3 {
        pub fn bevy(self) -> bevy::math::Vec3 {
            crate::space::vec3(bevy::math::Vec3::new(self.x, self.y, self.z))
        }
    }

    #[derive(Deserialize, Default)]
    #[serde(default)]
    pub struct LinearTransform {
        pub right: Vec3,
        pub forward: Vec3,
        pub trans: Vec3,
    }

    #[derive(Deserialize, Default)]
    #[serde(default, rename_all = "PascalCase")]
    pub struct ResourceCost {
        pub cost: i64,
        pub credit_type: i64,
    }

    #[derive(Deserialize, Default)]
    #[serde(default, rename_all = "PascalCase")]
    pub struct BaseRtsEntity {
        pub unit_id: Option<i64>,
        pub unit_faction: Option<i64>,
        pub display_name: Option<String>,
        pub tooltip_description: Option<String>,
        pub build_button: Option<String>,
        pub unit_portrait: Option<String>,
        pub unit_category: Option<String>,
        pub unit_type: Option<String>,
        pub movement_domain: Option<String>,
        pub max_health: Option<f32>,
        pub cost: Vec<ResourceCost>,
        /// Milliseconds.
        pub build_time: Option<f32>,
        pub experience_granted_on_death: Option<i64>,
    }

    /// `AntRef`; `-1` for none.
    #[derive(Deserialize, Default)]
    #[serde(default, rename_all = "PascalCase")]
    pub struct AntRef {
        pub asset_id: i64,
    }

    impl AntRef {
        pub fn id(&self) -> Option<u32> {
            u32::try_from(self.asset_id).ok().filter(|&id| id != 0)
        }
    }

    #[derive(Deserialize, Default)]
    #[serde(default, rename_all = "PascalCase")]
    pub struct AntAnimatable {
        pub animation_data: AntAnimationHandler,
    }

    #[derive(Deserialize, Default)]
    #[serde(default, rename_all = "PascalCase")]
    pub struct AntAnimationHandler {
        pub animatable: AntAnimatableData,
        pub root_controller: AntRef,
    }

    #[derive(Deserialize, Default)]
    #[serde(default, rename_all = "PascalCase")]
    pub struct AntAnimatableData {
        pub actor: AntRef,
    }

    /// Any `*EntityData`; only the mesh references matter here.
    #[derive(Deserialize, Default)]
    #[serde(default, rename_all = "PascalCase")]
    pub struct EntityMeshes {
        pub mesh: Option<Ref>,
        pub physics_mesh: Option<Ref>,
    }

    #[derive(Deserialize, Default)]
    #[serde(default, rename_all = "PascalCase")]
    pub struct Attackable {
        pub armor_rating: i64,
        pub target_type: String,
        /// `DamageType` values; enum arrays carry no type reference, so they arrive as numbers.
        pub vulnerabilities: Vec<i64>,
    }

    #[derive(Deserialize, Default)]
    #[serde(default, rename_all = "PascalCase")]
    pub struct AwarenessRange {
        pub range: f32,
        pub aggro_range: f32,
        pub leash_range: f32,
        pub stealth_detection_range: f32,
    }

    #[derive(Deserialize, Default)]
    #[serde(default, rename_all = "PascalCase")]
    pub struct Movement {
        pub movement_rate: f32,
        pub turn_rate: f32,
        pub turn_in_place_threshold: f32,
        pub acceleration_type: String,
        pub acceleration_factor: f32,
        pub entity_radius: f32,
        pub locomotion_type: String,
        pub crusher_type: String,
        pub air_ceiling: f32,
        pub pathfinding_type: Ref,
    }

    #[derive(Deserialize, Default)]
    #[serde(default, rename_all = "PascalCase")]
    pub struct TurretSmc {
        pub turret01_yaw_rotation_speed: f32,
        pub turret01_yaw_min_deviation: f32,
        pub turret01_yaw_max_deviation: f32,
        pub turret01_pitch_rotation_speed: f32,
        pub turret01_pitch_min_deviation: f32,
        pub turret01_pitch_max_deviation: f32,
    }

    #[derive(Deserialize, Default)]
    #[serde(default, rename_all = "PascalCase")]
    pub struct WeaponComponent {
        pub transform: LinearTransform,
        pub weapon_names: Vec<String>,
        pub weapons: Vec<Ref>,
        pub enabled: Option<bool>,
    }

    #[derive(Deserialize, Default)]
    #[serde(default, rename_all = "PascalCase")]
    pub struct WeaponData {
        pub shots: Vec<Ref>,
    }

    #[derive(Deserialize, Default)]
    #[serde(default, rename_all = "PascalCase")]
    pub struct ShotConfig {
        pub initial_speed: Option<f32>,
        pub hit_rate: Option<i64>,
    }

    #[derive(Deserialize, Default)]
    #[serde(default, rename_all = "PascalCase")]
    pub struct WeaponAttackRange {
        pub weapon_specs: Vec<WeaponSpec>,
    }

    #[derive(Deserialize)]
    #[serde(default, rename_all = "PascalCase")]
    pub struct WeaponSpec {
        pub weapon_name: String,
        pub weapon_display_name: Option<String>,
        pub disabled_count: i64,
        pub range: f32,
        pub minimum_range: f32,
        pub optimal_range: f32,
        pub damage_rating: i64,
        pub rate_of_fire: f32,
        pub first_shot_delay: f32,
        pub damage_delay: f32,
        pub damage_types: Vec<DamageTypeEntry>,
        pub target_type: String,
        pub direct_damage: bool,
        pub is_drive_by: bool,
        pub suicidal: bool,
    }

    impl Default for WeaponSpec {
        fn default() -> Self {
            WeaponSpec {
                weapon_name: String::new(),
                weapon_display_name: None,
                disabled_count: 0,
                range: 0.0,
                minimum_range: 0.0,
                optimal_range: 1.0,
                damage_rating: 0,
                rate_of_fire: 0.0,
                first_shot_delay: 0.0,
                damage_delay: 0.0,
                damage_types: Vec::new(),
                target_type: String::new(),
                direct_damage: false,
                is_drive_by: false,
                suicidal: false,
            }
        }
    }

    #[derive(Deserialize, Default)]
    #[serde(default, rename_all = "PascalCase")]
    pub struct DamageTypeEntry {
        pub bonus_damage: i64,
        pub damage_type: String,
    }

    #[derive(Deserialize, Default)]
    #[serde(default, rename_all = "PascalCase")]
    pub struct StructurePower {
        pub power_produced: i64,
        pub power_used: i64,
    }

    #[derive(Deserialize, Default)]
    #[serde(default, rename_all = "PascalCase")]
    pub struct SuperWeaponComponent {
        pub ability_to_unlock: Option<Ref>,
    }

    #[derive(Deserialize, Default)]
    #[serde(default, rename_all = "PascalCase")]
    pub struct SuperWeaponController {
        pub fire_super_weapon_threshold_ms: f32,
    }

    #[derive(Deserialize, Default)]
    #[serde(default, rename_all = "PascalCase")]
    pub struct ScudStormController {
        pub animation_load_time_ms: f32,
        pub fire_missile_threshold_ms: f32,
    }

    #[derive(Deserialize, Default)]
    #[serde(default, rename_all = "PascalCase")]
    pub struct Production {
        pub build_list: Vec<Ref>,
        pub researchable_upgrades: Vec<ResearchEntry>,
        pub max_queue_entries: i64,
        pub production_spawn_point: Option<Vec3>,
        pub exclusive_production_items: Vec<ExclusiveProductionItem>,
    }

    #[derive(Deserialize, Default)]
    #[serde(default, rename_all = "PascalCase")]
    pub struct ExclusiveProductionItem {
        pub spawn_point: Vec3,
        pub exclusive_production_types: Vec<Ref>,
        pub kill_occupier_on_producer_death: bool,
    }

    #[derive(Deserialize, Default)]
    #[serde(default, rename_all = "PascalCase")]
    pub struct Ammo {
        pub number_of_shots: u32,
        /// Milliseconds.
        pub reload_time_per_shot: f32,
        pub disable_until_full_reload: bool,
        pub weapon_specs_with_ammo: Vec<AmmoWeapon>,
    }

    #[derive(Deserialize, Default)]
    #[serde(default, rename_all = "PascalCase")]
    pub struct AmmoWeapon {
        pub weapon_spec_name: String,
    }

    #[derive(Deserialize, Default)]
    #[serde(default, rename_all = "PascalCase")]
    pub struct Repair {
        /// `UnitCategory` values.
        pub can_repair_filter: Vec<i64>,
        pub max_repair_distance: f32,
        pub min_repair_distance: f32,
        pub repair_interval: f32,
        pub repair_amount_per_tick: f32,
    }

    #[derive(Deserialize, Default)]
    #[serde(default, rename_all = "PascalCase")]
    pub struct Garrison {
        pub enabled: Option<bool>,
        pub capacity: u32,
        pub can_attack_from_garrison: bool,
        pub die_with_garrison: bool,
        pub rally_distance: f32,
        pub garrison_point_error: f32,
        pub garrison_point: Vec3,
        pub include_all: bool,
        pub include_infantry: bool,
        /// `UnitCategory` values.
        pub included_categories: Vec<i64>,
        pub entity_types: Vec<Ref>,
        pub excluded_entity_types: Vec<Ref>,
    }

    #[derive(Deserialize, Default)]
    #[serde(default, rename_all = "PascalCase")]
    pub struct GarrisonAttackRange {
        pub range_bonus: f32,
    }

    #[derive(Deserialize, Default)]
    #[serde(default, rename_all = "PascalCase")]
    pub struct GarrisonFire {
        pub transform: LinearTransform,
        pub field_of_view: f32,
    }

    #[derive(Deserialize, Default)]
    #[serde(default, rename_all = "PascalCase")]
    pub struct Garrisonable {
        pub size: u32,
    }

    #[derive(Deserialize, Default)]
    #[serde(default, rename_all = "PascalCase")]
    pub struct WaitPointLocator {
        pub transform: LinearTransform,
    }

    #[derive(Deserialize, Default)]
    #[serde(default, rename_all = "PascalCase")]
    pub struct RallyPointSystem {
        pub has_natural_rally: bool,
        pub natural_rally_point: Vec3,
        pub has_user_defined_rally: bool,
        pub user_defined_rally_point: Vec3,
    }

    #[derive(Deserialize, Default)]
    #[serde(default, rename_all = "PascalCase")]
    pub struct FlyingMovement {
        pub max_bank_angle: f32,
    }

    #[derive(Deserialize, Default)]
    #[serde(default, rename_all = "PascalCase")]
    pub struct ProductionEntry {
        pub product: Ref,
        pub unlocked: bool,
    }

    #[derive(Deserialize, Default)]
    #[serde(default, rename_all = "PascalCase")]
    pub struct ResearchEntry {
        pub upgrade: Ref,
        pub cost: Vec<ResourceCost>,
        pub build_time_sec: f32,
        pub target: String,
        pub unlocked: bool,
        pub mutually_exclusive: Vec<Ref>,
    }

    #[derive(Deserialize, Default)]
    #[serde(default, rename_all = "PascalCase")]
    pub struct Explosion {
        pub detonation_effect: Option<Ref>,
        pub blast_radius: f32,
        pub inner_blast_radius: f32,
        pub blast_damage: f32,
    }

    #[derive(Deserialize, Default)]
    #[serde(default, rename_all = "PascalCase")]
    pub struct Sellable {
        pub sell_refund_percentage: Option<f32>,
    }

    #[derive(Deserialize, Default)]
    #[serde(default, rename_all = "PascalCase")]
    pub struct BuildGridLayout {
        pub build_grid_volumes: Vec<BuildGridVolume>,
    }

    #[derive(Deserialize, Default)]
    #[serde(default, rename_all = "PascalCase")]
    pub struct BuildGridVolume {
        pub half_extents: Vec3,
        pub offset: Vec3,
    }

    #[derive(Deserialize, Default)]
    #[serde(default, rename_all = "PascalCase")]
    pub struct Squad {
        pub squad_member: Ref,
        pub is_squad_leader: bool,
        pub offset: Vec3,
    }

    #[derive(Deserialize, Default)]
    #[serde(default, rename_all = "PascalCase")]
    pub struct Upgradeable {
        pub upgrades: Vec<UpgradeEntry>,
    }

    #[derive(Deserialize, Default)]
    #[serde(default, rename_all = "PascalCase")]
    pub struct UpgradeEntry {
        pub upgrade: Ref,
    }

    #[derive(Deserialize, Default)]
    #[serde(default, rename_all = "PascalCase")]
    pub struct AbilityComponent {
        pub ability: Ref,
    }

    #[derive(Deserialize, Default)]
    #[serde(default, rename_all = "PascalCase")]
    pub struct Veterancy {
        pub veterancy_levels: Vec<VeterancyLevel>,
    }

    #[derive(Deserialize, Default)]
    #[serde(default, rename_all = "PascalCase")]
    pub struct VeterancyLevel {
        pub experience_required: i64,
        pub self_effect_appliers: Vec<Ref>,
    }

    /// Fields of the `Rts*Applier` classes that [`super::Effect`] keeps.
    #[derive(Deserialize, Default)]
    #[serde(default, rename_all = "PascalCase")]
    pub struct Applier {
        pub max_health_change: f32,
        pub health_regen_per_second: f32,
        pub rate_of_fire_change: f32,
        pub weapon_name: String,
        pub evaluation_type: String,
        pub amount: f32,
        pub movement_rate: f32,
    }

    #[derive(Deserialize, Default)]
    #[serde(default, rename_all = "PascalCase")]
    pub struct UnitUpgradeData {
        pub upgrade: Ref,
        pub parts_to_add: Vec<String>,
        pub parts_to_remove: Vec<String>,
        pub ability_to_unlock: Ref,
    }

    #[derive(Deserialize, Default)]
    #[serde(default, rename_all = "PascalCase")]
    pub struct Blueprint {
        pub event_connections: Vec<EventConnection>,
    }

    #[derive(Deserialize, Default)]
    #[serde(default, rename_all = "PascalCase")]
    pub struct EventConnection {
        pub source: Ref,
        pub target: Ref,
        pub source_event: EventSpec,
        pub target_event: EventSpec,
    }

    #[derive(Deserialize, Default)]
    #[serde(default, rename_all = "PascalCase")]
    pub struct EventSpec {
        pub id: i64,
    }

    #[derive(Deserialize, Default)]
    #[serde(default, rename_all = "PascalCase")]
    pub struct ChildSpawn {
        pub child_entity_type: Ref,
        pub transform: LinearTransform,
    }

    #[derive(Deserialize, Default)]
    #[serde(default, rename_all = "PascalCase")]
    pub struct ChangeSquadMembers {
        pub squad_members: Vec<Ref>,
    }

    #[derive(Deserialize, Default)]
    #[serde(default, rename_all = "PascalCase")]
    pub struct TunnelAccess {
        pub rally_distance: f32,
        pub garrison_point_error: f32,
        pub garrison_point: Vec3,
    }

    #[derive(Deserialize, Default)]
    #[serde(default, rename_all = "PascalCase")]
    pub struct ForwardDeploy {
        pub enabled: bool,
        pub mana_cost: f32,
        pub deploy_time: f32,
        pub unit_list: Vec<Ref>,
    }

    #[derive(Deserialize, Default)]
    #[serde(default, rename_all = "PascalCase")]
    pub struct AbilityCaster {
        pub max_mana: f32,
        pub mana_regen_per_sec: f32,
    }

    #[derive(Deserialize, Default)]
    #[serde(default, rename_all = "PascalCase")]
    pub struct DestructibleProp {
        pub crushable_type: String,
        pub allow_crush_on_structure_placement: bool,
    }

    #[derive(Deserialize, Default)]
    #[serde(default, rename_all = "PascalCase")]
    pub struct DeathBehavior {
        /// Milliseconds.
        pub decay_time: f32,
    }

    #[derive(Deserialize, Default)]
    #[serde(default, rename_all = "PascalCase")]
    pub struct PowerExclusion {
        pub exclusion_range: f32,
    }

    #[derive(Deserialize, Default)]
    #[serde(default, rename_all = "PascalCase")]
    pub struct Upgrade {
        #[serde(rename = "DisplayNameID")]
        pub display_name_id: Option<String>,
        pub tooltip_description: Option<String>,
        pub gameplay_notes: Option<String>,
        pub button_icon: Option<String>,
    }

    #[derive(Deserialize, Default)]
    #[serde(default, rename_all = "PascalCase")]
    pub struct BlueprintCollection {
        #[serde(rename = "FactionID")]
        pub faction_id: i64,
        pub faction_units: Vec<Ref>,
        pub player_power_weapon_blueprints: Vec<Ref>,
    }

    #[derive(Deserialize, Default)]
    #[serde(default, rename_all = "PascalCase")]
    pub struct General {
        pub faction: i64,
        pub server_name: Option<String>,
        pub general_powers: Vec<Ref>,
        pub units: Vec<CustomUnit>,
        pub skins: Vec<GeneralSkin>,
    }

    #[derive(Deserialize, Default)]
    #[serde(default, rename_all = "PascalCase")]
    pub struct CustomUnit {
        pub factory: Ref,
        pub unit_produced: Ref,
        pub unit_replaced: Ref,
        pub unlocked: bool,
    }

    #[derive(Deserialize, Default)]
    #[serde(default, rename_all = "PascalCase")]
    pub struct GeneralSkin {
        pub general_icon: Option<String>,
    }

    #[derive(Deserialize, Default)]
    #[serde(default, rename_all = "PascalCase")]
    pub struct ResourceHarvester {
        pub resource_type: String,
        pub max_resources: i64,
        pub harvest_point_cost: i64,
        pub harvest_engage_time: f32,
        #[serde(rename = "HarvestRPS")]
        pub harvest_rps: f32,
        pub harvest_disengage_time: f32,
        pub deposit_engage_time: f32,
        #[serde(rename = "DepositRPS")]
        pub deposit_rps: f32,
        pub deposit_disengage_time: f32,
    }

    #[derive(Deserialize, Default)]
    #[serde(default, rename_all = "PascalCase")]
    pub struct ResourceCollector {
        pub resource_type: String,
        pub deposit_point: Vec3,
        pub wait_point: Vec3,
        pub wait_distance: f32,
        pub depositors: Vec<Ref>,
        pub ideal_harvester_count: i64,
    }

    #[derive(Deserialize, Default)]
    #[serde(default, rename_all = "PascalCase")]
    pub struct ResourceDistributor {
        pub resource_type: String,
        pub max_resources: i64,
        /// Milliseconds.
        pub delivery_period: f32,
        pub delivery_amount: i64,
        pub autostart: bool,
    }

    #[derive(Deserialize, Default)]
    #[serde(default, rename_all = "PascalCase")]
    pub struct HarvestableResource {
        pub resource_type: String,
        pub max_resources: i64,
        pub harvest_points: Vec<HarvestPoint>,
        pub wait_point: Vec3,
        pub wait_distance: f32,
    }

    #[derive(Deserialize, Default)]
    #[serde(default, rename_all = "PascalCase")]
    pub struct HarvestPoint {
        pub harvest_point_local_space: Vec3,
    }

    #[derive(Deserialize, Default)]
    #[serde(default, rename_all = "PascalCase")]
    pub struct OilZone {
        pub initial_oil_supply: i64,
    }

    #[derive(Deserialize, Default)]
    #[serde(default, rename_all = "PascalCase")]
    pub struct PlayerData {
        pub faction: i64,
        pub structure_power_penalty: Option<Ref>,
    }

    #[derive(Deserialize, Default)]
    #[serde(default, rename_all = "PascalCase")]
    pub struct StructurePowerPenalty {
        pub percentage_build_time_increase: i64,
    }
}

/// One parsed EBX file plus the name index for following imports.
struct Doc<'a> {
    ebx: Ebx,
    index: &'a NameIndex,
    materials: &'static crate::materials::PhysicsMaterials,
}

impl<'a> Doc<'a> {
    fn load(archive: &Archive, index: &'a NameIndex, name: &str) -> Result<Self> {
        let ebx = Ebx::parse(&archive.read_ebx(name)?).with_context(|| format!("parsing {name}"))?;
        Ok(Doc { ebx, index, materials: crate::materials::PhysicsMaterials::shared(archive) })
    }

    /// First instance of `class`, deserialized.
    fn first<T: DeserializeOwned>(&self, class: &str) -> Result<Option<T>> {
        Ok(self.ebx.read_first(class).transpose()?)
    }

    fn all<T: DeserializeOwned>(&self, class: &str) -> Result<Vec<T>> {
        Ok(self.ebx.read_all(class).collect::<Result<_, _>>()?)
    }

    fn read<T: DeserializeOwned>(&self, r: &Ref) -> Result<Option<T>> {
        Ok(self.ebx.read_ref(r).transpose()?)
    }

    /// Asset name an import points at.
    fn name(&self, r: &Ref) -> Option<String> {
        r.file().and_then(|f| self.index.get(f)).map(str::to_owned)
    }

    fn names(&self, refs: &[Ref]) -> Vec<String> {
        refs.iter().filter_map(|r| self.name(r)).collect()
    }

    /// Asset name of an import value.
    fn import_name(&self, v: &ebx::Value) -> Option<String> {
        match v {
            ebx::Value::Import(i) => self.index.get(&self.ebx.imports.get(*i)?.0).map(str::to_owned),
            _ => None,
        }
    }

    /// The physics material a `MaterialPair` value imports.
    fn pair(&self, v: &ebx::Value) -> Option<crate::materials::Material> {
        let ebx::Value::Import(i) = v else { return None };
        let (file, instance) = *self.ebx.imports.get(*i)?;
        self.materials.of(&Ref::Import { file, instance })
    }
}

/// The effects of a unit's final health state: the `Health` 0 state of its own part
/// (`RtsPartComponentData`), else its breakable parts that go at full damage.
fn death_effects(doc: &Doc) -> Vec<DeathEffect> {
    use ebx::Value;
    let items = |v: &Value, f: &str| v.field(f).map_or(&[][..], Value::items).to_vec();
    let mut states: Vec<Value> = doc
        .ebx
        .instances_of("RtsPartComponentData")
        .flat_map(|p| items(&p.value, "HealthStates"))
        .filter_map(|s| doc.ebx.instance(&s).map(|i| i.value.clone()))
        .filter(|s| s.field("Health").and_then(Value::as_f32) == Some(0.0))
        .collect();
    if states.is_empty() {
        states = doc
            .ebx
            .instances_of("BreakablePartComponentData")
            .filter(|p| p.value.field("HealthPercentage").and_then(Value::as_f32) == Some(100.0))
            .map(|p| p.value.clone())
            .collect();
    }
    let offset = |v: &Value, field: &str| v.field(field).and_then(crate::space::ebx_transform).map_or(Vec3::ZERO, |m| m.w_axis.truncate());
    let mut effects = Vec::new();
    for object in states.iter().flat_map(|s| items(s, "Objects")) {
        let Some(object) = doc.ebx.instance(&object) else { continue };
        let found = match object.type_name.as_str() {
            "ExplosionEntityData" => {
                object.value.field("DetonationEffect").and_then(|e| doc.import_name(e)).map(|e| (e, offset(&object.value, "Transform")))
            }
            "ReferenceObjectData" => object
                .value
                .field("Blueprint")
                .and_then(|b| doc.import_name(b))
                .filter(|b| b.contains("/vfx/"))
                .map(|e| (e, offset(&object.value, "BlueprintTransform"))),
            _ => None,
        };
        if let Some((effect, offset)) = found {
            effects.push(DeathEffect { effect, offset });
        }
    }
    effects
}

/// Members of the game's `DamageType` enum, in value order (as declared in the blueprints' EBX).
const DAMAGE_TYPES: [&str; 7] = ["Infantry", "Light", "Heavy", "Structure", "AntiGarrison", "Mechanical", "SpecOps"];

fn damage_type_name(value: i64) -> String {
    usize::try_from(value).ok().and_then(|i| DAMAGE_TYPES.get(i)).map_or_else(|| value.to_string(), |n| (*n).to_owned())
}

/// Members of the game's `UnitCategory` enum, in value order (as declared in the blueprints' EBX).
/// Later values appear only as bare numbers in filters and keep their number as the name.
const UNIT_CATEGORIES: [&str; 10] = [
    "None",
    "Aircraft",
    "Infantry",
    "ProductionStructure",
    "CoreStructure",
    "TechnologyStructure",
    "DefenseStructure",
    "LightArmorVehicle",
    "MediumArmorVehicle",
    "HeavyArmorVehicle",
];

fn unit_category_name(value: i64) -> String {
    usize::try_from(value).ok().and_then(|i| UNIT_CATEGORIES.get(i)).map_or_else(|| value.to_string(), |n| (*n).to_owned())
}

/// Enum member without its `Type_` prefix (`UnitCategory_Infantry` → `Infantry`).
fn strip_enum(name: String) -> String {
    match name.split_once('_') {
        Some((_, rest)) => rest.to_owned(),
        None => name,
    }
}

fn cost_of(entries: &[raw::ResourceCost]) -> Cost {
    let mut cost = Cost::default();
    for entry in entries {
        match entry.credit_type {
            0 => cost.gold += entry.cost,
            1 => cost.oil += entry.cost,
            // CreditType_Ability is a 0/1 counter on every unit, not a price.
            _ => {}
        }
    }
    cost
}

/// Component classes mapped into [`UnitDef`].
const MAPPED_TYPES: &[&str] = &[
    "BaseRtsEntityComponentData",
    "RtsAttackableComponentData",
    "RtsAwarenessRangeComponentData",
    "RtsMovementComponentData",
    "RtsWeaponComponentData",
    "RtsWeaponAttackRangeComponentData",
    "RtsWeaponData",
    "RtsShotConfigData",
    "RtsStructurePowerData",
    "RtsSuperWeaponComponentData",
    "RtsStructureSuperWeaponControllerData",
    "RtsStructureScudStormControllerData",
    "RtsProductionComponentData",
    "RtsSellableComponentData",
    "RtsBuildGridLayoutComponentData",
    "RtsUpgradeableData",
    "RtsUnitUpgradeData",
    "RtsUnitAbilityComponentData",
    "RtsVeterancyComponentData",
    "RtsTunnelAccessComponentData",
    "RtsForwardDeployComponentData",
    "RtsServerDestructiblePropData",
    "RtsDeathBehaviorData",
    "RtsPlayerPowerExclusionData",
    "RtsAmmoComponentData",
    "RtsRepairComponentData",
    "RtsGarrisonComponentData",
    "RtsGarrisonableComponentData",
    "RtsGarrisonFireComponentData",
    "RtsGarrisonAttackRangeComponentData",
    "RtsFixedWingAircraftComponentData",
    "RtsFixedWingAircraftControllerComponentData",
    "RtsExclusiveProductionPointComponentData",
    "RtsWaitPointLocatorData",
    "RtsResourceHarvesterComponentData",
    "RtsResourceCollectorComponentData",
    "RtsResourceDistributorComponentData",
    "RtsHarvestableResourceComponentData",
    "RtsOilZoneComponentData",
    "RtsBuiltOnExistingStructureComponentData",
];

/// Component classes that carry presentation or engine wiring rather than gameplay stats.
const IGNORED_TYPES: &[&str] = &[
    "RtsEffectComponentData",
    "RtsAntAnimatableComponentData",
    "RtsBoneMaterialComponentData",
    "RtsUnitSoundsComponentData",
    "RtsSelectableComponentData",
    "RtsMeshSwapComponentData",
    "RtsGameplayEffectMappingComponentData",
    "RtsPartComponentData",
    "RtsUnitAbilityCasterData",
    "RtsBuildGridAABBComponentData",
    "RtsAntVehiclePhysicsComponentData",
    "RtsBreakableModelPhysicsComponentData",
    "RtsNoMovementComponentData",
    "RtsStructureUnitProductionControllerData",
    "RtsStructureResearchControllerData",
    "RtsStructureUpgradeControllerData",
    "RtsSquadLeaderComponentData",
    "RtsSquadMemberComponentData",
    "RtsNaturalRallyPointComponentData",
    "RtsRallyPointSystemComponentData",
    "RtsUserDefinedRallyPointComponentData",
    "RtsEntityEventEntityData",
    // The harvester's client-side transport-mode animation.
    "RtsPlayAnimationData",
    // Locator markers for the collector's deposit and wait points, which the collector itself lists.
    "RtsDepositPointLocatorData",
    "RtsWaitPointLocatorData",
    "RtsHarvestPointLocatorData",
    // Animation bindings of the economy components.
    "RtsStructureResourceCollectorControllerData",
    "RtsStructureResourceDistributorControllerData",
    "RtsStructureResourceSupplyControllerData",
];

fn parse_unit(doc: &Doc, id: &str) -> Result<UnitDef> {
    let classes = || doc.ebx.instances.iter().map(|i| i.type_name.as_str());
    let blueprint_type = classes().find(|t| t.ends_with("Blueprint")).unwrap_or_default().to_owned();

    let base: raw::BaseRtsEntity = doc.first("BaseRtsEntityComponentData")?.unwrap_or_default();
    let category = base.unit_category.map(strip_enum);
    let movement_domain = base.movement_domain.map(strip_enum);
    let kind = match blueprint_type.as_str() {
        "RtsStructureBlueprint" => UnitKind::Structure,
        "RtsInfantryBlueprint" => UnitKind::Infantry,
        "RtsSquadBlueprint" => UnitKind::Squad,
        "RtsProjectileBlueprint" => UnitKind::Projectile,
        "RtsAntVehicleBlueprint" if movement_domain.as_deref() == Some("Air") || category.as_deref() == Some("Aircraft") => UnitKind::Aircraft,
        "RtsAntVehicleBlueprint" => UnitKind::Vehicle,
        _ => UnitKind::Other,
    };

    // Entity data names the render mesh; squads only carry a physics proxy mesh.
    let mut entity_meshes = Vec::new();
    for instance in doc.ebx.instances.iter().filter(|i| i.type_name.ends_with("EntityData")) {
        entity_meshes.push(ebx::from_instance::<raw::EntityMeshes>(&doc.ebx, instance)?);
    }
    let mesh = entity_meshes
        .iter()
        .find_map(|m| m.mesh.as_ref().and_then(|r| doc.name(r)))
        .or_else(|| entity_meshes.iter().find_map(|m| m.physics_mesh.as_ref().and_then(|r| doc.name(r))));
    let art_path = mesh.as_deref().and_then(|m| m.strip_suffix("_mesh")).map(str::to_owned);

    let armor = doc.first::<raw::Attackable>("RtsAttackableComponentData")?.map(|a| Armor {
        rating: a.armor_rating,
        target_type: strip_enum(a.target_type),
        vulnerabilities: a.vulnerabilities.iter().map(|&v| damage_type_name(v)).collect(),
    });

    let awareness = doc.first::<raw::AwarenessRange>("RtsAwarenessRangeComponentData")?.map(|a| Awareness {
        range: a.range,
        aggro_range: a.aggro_range,
        leash_range: a.leash_range,
        stealth_detection_range: a.stealth_detection_range,
    });

    let movement = doc.first::<raw::Movement>("RtsMovementComponentData")?.map(|m| Movement {
        speed: m.movement_rate,
        turn_rate: m.turn_rate,
        turn_in_place_threshold_deg: m.turn_in_place_threshold,
        acceleration: strip_enum(m.acceleration_type),
        acceleration_factor: m.acceleration_factor,
        radius: m.entity_radius,
        locomotion: strip_enum(m.locomotion_type),
        crusher: strip_enum(m.crusher_type),
        air_ceiling: m.air_ceiling,
        pathfinding_type: doc.name(&m.pathfinding_type),
    });

    let turret = doc.first::<raw::TurretSmc>("TurretSMCData")?.map(|t| Turret {
        yaw_speed_deg: t.turret01_yaw_rotation_speed,
        yaw_min_deg: t.turret01_yaw_min_deviation,
        yaw_max_deg: t.turret01_yaw_max_deviation,
        pitch_speed_deg: t.turret01_pitch_rotation_speed,
        pitch_min_deg: t.turret01_pitch_min_deviation,
        pitch_max_deg: t.turret01_pitch_max_deviation,
    });

    // Projectile data per weapon name: a weapon component's names and RtsWeaponData are parallel lists.
    #[derive(Clone, Default)]
    struct Shot {
        speed: Option<f32>,
        hit_rate: Option<i64>,
        mount: Option<Vec3>,
    }
    let mut shots: HashMap<String, Shot> = HashMap::new();
    // A weapon is live if any component carrying it starts enabled.
    let mut live: HashMap<String, bool> = HashMap::new();
    for component in doc.all::<raw::WeaponComponent>("RtsWeaponComponentData")? {
        let mount = Some(component.transform.trans.bevy());
        for name in &component.weapon_names {
            *live.entry(name.clone()).or_default() |= component.enabled.unwrap_or(true);
        }
        for (name, data) in component.weapon_names.iter().zip(&component.weapons) {
            let data: Option<raw::WeaponData> = doc.read(data)?;
            let shot: Option<raw::ShotConfig> = match data.as_ref().and_then(|d| d.shots.first()) {
                Some(r) => doc.read(r)?,
                None => None,
            };
            let shot = shot.unwrap_or_default();
            shots.entry(name.clone()).or_insert(Shot { speed: shot.initial_speed, hit_rate: shot.hit_rate, mount });
        }
    }
    let mut weapons = Vec::new();
    for component in doc.all::<raw::WeaponAttackRange>("RtsWeaponAttackRangeComponentData")? {
        for spec in component.weapon_specs {
            let Shot { speed: projectile_speed, hit_rate, mount } = shots.get(&spec.weapon_name).cloned().unwrap_or_default();
            weapons.push(WeaponDef {
                enabled: spec.disabled_count == 0 && live.get(&spec.weapon_name).copied().unwrap_or(true),
                display_name_key: spec.weapon_display_name.filter(|s| !s.is_empty()),
                range: spec.range,
                min_range: spec.minimum_range,
                optimal_range: spec.optimal_range,
                damage: spec.damage_rating,
                rate_of_fire: spec.rate_of_fire,
                first_shot_delay: spec.first_shot_delay,
                damage_delay: spec.damage_delay,
                bonuses: spec
                    .damage_types
                    .into_iter()
                    .map(|b| DamageBonus { damage_type: strip_enum(b.damage_type), bonus_percent: b.bonus_damage })
                    .collect(),
                target: strip_enum(spec.target_type),
                direct_damage: spec.direct_damage,
                drive_by: spec.is_drive_by,
                suicidal: spec.suicidal,
                projectile_speed,
                hit_rate,
                mount,
                name: spec.weapon_name,
            });
        }
    }

    let power = doc.first::<raw::StructurePower>("RtsStructurePowerData")?.map(|p| Power { produced: p.power_produced, used: p.power_used });

    // The repair turret reuses the superweapon controller for its animations, so only the
    // component that unlocks an ability makes a superweapon.
    let superweapon = match doc.first::<raw::SuperWeaponComponent>("RtsSuperWeaponComponentData")? {
        Some(c) => {
            let controller = doc.first::<raw::SuperWeaponController>("RtsStructureSuperWeaponControllerData")?;
            let scud = doc.first::<raw::ScudStormController>("RtsStructureScudStormControllerData")?;
            let threshold_ms =
                scud.as_ref().map(|s| s.fire_missile_threshold_ms).or(controller.map(|c| c.fire_super_weapon_threshold_ms)).unwrap_or(0.0);
            Some(Superweapon {
                ability: c.ability_to_unlock.as_ref().and_then(|r| doc.name(r)),
                fire_threshold: threshold_ms / 1000.0,
                load_time: scud.map(|s| s.animation_load_time_ms / 1000.0),
            })
        }
        None => None,
    };

    let production = match doc.first::<raw::Production>("RtsProductionComponentData")? {
        Some(p) => {
            let mut build_list = Vec::new();
            for entry in &p.build_list {
                let Some(entry) = doc.read::<raw::ProductionEntry>(entry)? else { continue };
                if let Some(product) = doc.name(&entry.product) {
                    build_list.push(BuildEntry { product, unlocked: entry.unlocked });
                }
            }
            let research = p
                .researchable_upgrades
                .iter()
                .filter_map(|r| {
                    Some(ResearchEntry {
                        upgrade: doc.name(&r.upgrade)?,
                        cost: cost_of(&r.cost),
                        build_time: r.build_time_sec,
                        target: strip_enum(r.target.clone()),
                        unlocked: r.unlocked,
                        mutually_exclusive: doc.names(&r.mutually_exclusive),
                    })
                })
                .collect();
            let mut exclusive = Vec::new();
            for item in &p.exclusive_production_items {
                let mut types = Vec::new();
                for entry in &item.exclusive_production_types {
                    if let Some(product) = doc.read::<raw::ProductionEntry>(entry)?.and_then(|e| doc.name(&e.product)) {
                        types.push(product);
                    }
                }
                exclusive.push(ExclusiveSlot {
                    spawn_point: item.spawn_point.bevy(),
                    types,
                    kill_occupier_on_producer_death: item.kill_occupier_on_producer_death,
                });
            }
            Some(Production {
                build_list,
                research,
                max_queue: p.max_queue_entries,
                spawn_point: p.production_spawn_point.map(raw::Vec3::bevy),
                exclusive,
            })
        }
        None => None,
    };

    let footprint = doc
        .all::<raw::BuildGridLayout>("RtsBuildGridLayoutComponentData")?
        .into_iter()
        .flat_map(|l| l.build_grid_volumes)
        .map(|v| GridVolume { half_extents: v.half_extents.bevy().abs(), offset: v.offset.bevy() })
        .collect();

    // Rosters that an upgrade swaps in are `Squad` instances too; the default roster is the rest.
    let swapped: Vec<Ref> =
        doc.all::<raw::ChangeSquadMembers>("RtsChangeSquadMembersEntityData")?.into_iter().flat_map(|c| c.squad_members).collect();
    let squad_member = |r: &Ref| -> Result<Option<SquadMember>> {
        let Some(s) = doc.read::<raw::Squad>(r)? else { return Ok(None) };
        Ok(doc.name(&s.squad_member).map(|unit| SquadMember { unit, leader: s.is_squad_leader, offset: s.offset.bevy() }))
    };
    let mut squad = Vec::new();
    for (i, instance) in doc.ebx.instances.iter().enumerate() {
        if instance.type_name == "Squad" && !swapped.contains(&Ref::Instance(i)) {
            squad.extend(squad_member(&Ref::Instance(i))?);
        }
    }

    let upgrades = doc
        .first::<raw::Upgradeable>("RtsUpgradeableData")?
        .map(|u| u.upgrades.iter().filter_map(|e| doc.name(&e.upgrade)).collect())
        .unwrap_or_default();

    let mut abilities: Vec<String> =
        doc.all::<raw::AbilityComponent>("RtsUnitAbilityComponentData")?.iter().filter_map(|a| doc.name(&a.ability)).collect();
    abilities.sort();
    abilities.dedup();

    let mut veterancy = Vec::new();
    for level in doc.first::<raw::Veterancy>("RtsVeterancyComponentData")?.map(|v| v.veterancy_levels).unwrap_or_default() {
        let mut effects = Vec::new();
        for applier in &level.self_effect_appliers {
            effects.extend(effect(doc, applier)?);
        }
        veterancy.push(VeterancyLevel { experience: level.experience_required, effects });
    }

    let unit_upgrades = unit_upgrades(doc, &squad_member)?;

    let tunnel = doc.first::<raw::TunnelAccess>("RtsTunnelAccessComponentData")?.map(|t| TunnelAccess {
        garrison_point: t.garrison_point.bevy(),
        garrison_point_error: t.garrison_point_error,
        rally_distance: t.rally_distance,
    });
    let forward_deploy = doc.first::<raw::ForwardDeploy>("RtsForwardDeployComponentData")?.map(|f| ForwardDeploy {
        enabled: f.enabled,
        mana_cost: f.mana_cost,
        deploy_time: f.deploy_time,
        units: doc.names(&f.unit_list),
    });
    let mana = doc
        .first::<raw::AbilityCaster>("RtsUnitAbilityCasterData")?
        .filter(|c| c.max_mana > 0.0)
        .map(|c| Mana { max: c.max_mana, regen: c.mana_regen_per_sec });
    let prop = doc.first::<raw::DestructibleProp>("RtsServerDestructiblePropData")?;
    let destructible = (blueprint_type == "RtsBreakableModelBlueprint" || prop.is_some()).then(|| {
        let mut debris: Vec<String> =
            doc.ebx.imports.iter().filter_map(|(file, _)| doc.index.get(file)).filter(|n| n.contains("debriscluster")).map(str::to_owned).collect();
        debris.sort();
        debris.dedup();
        Destructible {
            crushable: prop.as_ref().map(|p| strip_enum(p.crushable_type.clone())).filter(|c| c.ends_with("Crushable") && !c.starts_with("No")),
            crush_on_placement: prop.as_ref().is_some_and(|p| p.allow_crush_on_structure_placement),
            debris,
        }
    });
    let decay_time = doc.first::<raw::DeathBehavior>("RtsDeathBehaviorData")?.map(|d| d.decay_time / 1000.0);
    let power_exclusion_range = doc.first::<raw::PowerExclusion>("RtsPlayerPowerExclusionData")?.map(|p| p.exclusion_range);

    let mut unmapped: Vec<String> = classes()
        .filter(|t| t.starts_with("Rts") && !t.ends_with("Blueprint") && !t.ends_with("EntityData"))
        .filter(|t| !t.ends_with("Applier") && !t.starts_with("RtsUnitAbility") && !t.starts_with("RtsWeaponAbility"))
        .filter(|t| !MAPPED_TYPES.contains(t) && !IGNORED_TYPES.contains(t))
        .map(str::to_owned)
        .collect();
    unmapped.sort();
    unmapped.dedup();

    let master_skeleton = doc.ebx.imports.iter().filter_map(|(file, _)| doc.index.get(file)).find(|name| name.ends_with("_mskl")).map(str::to_owned);
    let anim = doc.first::<raw::AntAnimatable>("RtsAntAnimatableComponentData")?.and_then(|a| {
        let data = a.animation_data;
        Some(AnimBinding { actor: data.animatable.actor.id()?, root: data.root_controller.id()? })
    });

    let explosions = doc.all::<raw::Explosion>("ExplosionEntityData")?;
    let death_effect = explosions.iter().find_map(|e| Some((doc.name(e.detonation_effect.as_ref()?)?, e.blast_radius)));
    let death_effects = death_effects(doc);
    let material = ["RtsAntVehicleEntityData", "RtsInfantryEntityData"]
        .iter()
        .find_map(|c| doc.ebx.instances_of(c).next())
        .and_then(|i| i.value.field("MaterialPair"))
        .and_then(|v| doc.pair(v));
    let bone_materials = doc
        .ebx
        .instances_of("RtsBoneMaterialComponentData")
        .map(|i| BoneMaterial {
            material: i.value.field("MaterialPair").and_then(|v| doc.pair(v)),
            effect: i.value.field("Effect").and_then(|v| doc.import_name(v)),
            bones: i
                .value
                .field("BoneInfo")
                .map_or(&[][..], ebx::Value::items)
                .iter()
                .filter_map(|b| Some(b.field("boneName")?.as_str()?.to_owned()))
                .collect(),
        })
        .collect();
    let blast = explosions.iter().find(|e| e.blast_damage > 0.0 && e.blast_radius > 0.0).map(|e| Blast {
        effect: e.detonation_effect.as_ref().and_then(|r| doc.name(r)),
        damage: e.blast_damage,
        inner_radius: e.inner_blast_radius,
        radius: e.blast_radius,
    });

    let ammo = doc.first::<raw::Ammo>("RtsAmmoComponentData")?.map(|a| AmmoDef {
        shots: a.number_of_shots,
        reload_per_shot: a.reload_time_per_shot / 1000.0,
        disable_until_full: a.disable_until_full_reload,
        weapons: a.weapon_specs_with_ammo.into_iter().map(|w| w.weapon_spec_name).collect(),
    });

    let repair = doc.first::<raw::Repair>("RtsRepairComponentData")?.map(|r| RepairDef {
        categories: r.can_repair_filter.iter().map(|&c| unit_category_name(c)).collect(),
        max_distance: r.max_repair_distance,
        min_distance: r.min_repair_distance,
        interval: r.repair_interval,
        amount_per_tick: r.repair_amount_per_tick,
    });

    let garrison = match doc.first::<raw::Garrison>("RtsGarrisonComponentData")? {
        Some(g) => {
            let range_bonus = doc.first::<raw::GarrisonAttackRange>("RtsGarrisonAttackRangeComponentData")?.map_or(0.0, |r| r.range_bonus);
            let fire_points = doc
                .all::<raw::GarrisonFire>("RtsGarrisonFireComponentData")?
                .into_iter()
                .map(|f| FirePoint {
                    position: f.transform.trans.bevy(),
                    forward: f.transform.forward.bevy().with_y(0.0).normalize_or_zero(),
                    field_of_view_deg: f.field_of_view,
                })
                .collect();
            Some(GarrisonDef {
                enabled: g.enabled.unwrap_or(true),
                capacity: g.capacity,
                can_attack: g.can_attack_from_garrison,
                die_with_garrison: g.die_with_garrison,
                rally_distance: g.rally_distance,
                point_error: g.garrison_point_error,
                point: g.garrison_point.bevy(),
                include_all: g.include_all,
                include_infantry: g.include_infantry,
                included_categories: g.included_categories.iter().map(|&c| unit_category_name(c)).collect(),
                entity_types: doc.names(&g.entity_types),
                excluded_entity_types: doc.names(&g.excluded_entity_types),
                range_bonus,
                fire_points,
            })
        }
        None => None,
    };
    let harvester = doc.first::<raw::ResourceHarvester>("RtsResourceHarvesterComponentData")?.map(|h| Harvester {
        resource: strip_enum(h.resource_type),
        capacity: h.max_resources,
        harvest_point_cost: h.harvest_point_cost,
        harvest_engage: h.harvest_engage_time,
        harvest_rate: h.harvest_rps,
        harvest_disengage: h.harvest_disengage_time,
        deposit_engage: h.deposit_engage_time,
        deposit_rate: h.deposit_rps,
        deposit_disengage: h.deposit_disengage_time,
    });
    let collector = doc.first::<raw::ResourceCollector>("RtsResourceCollectorComponentData")?.map(|c| Collector {
        resource: strip_enum(c.resource_type),
        deposit_point: c.deposit_point.bevy(),
        wait_point: c.wait_point.bevy(),
        wait_distance: c.wait_distance,
        depositors: doc.names(&c.depositors),
        ideal_harvesters: c.ideal_harvester_count,
    });
    let distributor = doc.first::<raw::ResourceDistributor>("RtsResourceDistributorComponentData")?.map(|d| Distributor {
        resource: strip_enum(d.resource_type),
        max_resources: d.max_resources,
        period: d.delivery_period / 1000.0,
        amount: d.delivery_amount,
        autostart: d.autostart,
    });
    let harvestable = doc.first::<raw::HarvestableResource>("RtsHarvestableResourceComponentData")?.map(|h| Harvestable {
        resource: strip_enum(h.resource_type),
        max_resources: h.max_resources,
        harvest_points: h.harvest_points.iter().map(|p| p.harvest_point_local_space.bevy()).collect(),
        wait_point: h.wait_point.bevy(),
        wait_distance: h.wait_distance,
    });
    let oil_supply = doc.first::<raw::OilZone>("RtsOilZoneComponentData")?.map(|o| o.initial_oil_supply);
    let built_on_existing = classes().any(|t| t == "RtsBuiltOnExistingStructureComponentData");

    let non_empty = |s: Option<String>| s.filter(|s| !s.is_empty());
    Ok(UnitDef {
        id: id.to_owned(),
        unit_id: base.unit_id,
        blueprint_type,
        kind,
        faction: base.unit_faction.and_then(Faction::from_id),
        display_name_key: non_empty(base.display_name),
        description_key: non_empty(base.tooltip_description),
        build_button: non_empty(base.build_button),
        portrait: non_empty(base.unit_portrait),
        category,
        unit_type: base.unit_type.map(strip_enum),
        movement_domain,
        mesh,
        art_path,
        max_health: base.max_health,
        cost: cost_of(&base.cost),
        build_time: base.build_time.map(|ms| ms / 1000.0),
        experience_on_death: base.experience_granted_on_death,
        armor,
        awareness,
        movement,
        turret,
        weapons,
        power,
        superweapon,
        production,
        sell_refund: doc.first::<raw::Sellable>("RtsSellableComponentData")?.and_then(|s| s.sell_refund_percentage),
        footprint,
        squad,
        upgrades,
        abilities,
        veterancy,
        unit_upgrades,
        tunnel,
        forward_deploy,
        mana,
        destructible,
        decay_time,
        blast,
        power_exclusion_range,
        built_by: Vec::new(),
        unmapped,
        master_skeleton,
        anim,
        death_effect,
        death_effects,
        material,
        bone_materials,
        ammo,
        repair,
        garrison,
        garrison_size: doc.first::<raw::Garrisonable>("RtsGarrisonableComponentData")?.map(|g| g.size),
        fixed_wing: classes().any(|t| t == "RtsFixedWingAircraftComponentData"),
        airfield: classes().any(|t| t == "RtsFixedWingAircraftControllerComponentData"),
        max_bank_deg: doc.first::<raw::FlyingMovement>("FlyingMovementData")?.map(|f| f.max_bank_angle),
        wait_point: doc
            .first::<raw::WaitPointLocator>("RtsWaitPointLocatorData")?
            .map(|w| (w.transform.trans.bevy(), w.transform.right.bevy().length())),
        natural_rally: doc
            .first::<raw::RallyPointSystem>("RtsRallyPointSystemComponentData")?
            .filter(|r| r.has_natural_rally)
            .map(|r| r.natural_rally_point.bevy()),
        user_rally: doc
            .first::<raw::RallyPointSystem>("RtsRallyPointSystemComponentData")?
            .filter(|r| r.has_user_defined_rally)
            .map(|r| r.user_defined_rally_point.bevy()),
        harvester,
        collector,
        distributor,
        harvestable,
        oil_supply,
        built_on_existing,
    })
}

/// Blueprint event ids are the hash of the event name (the EBX field-name hash), as signed 32-bit.
fn event_id(name: &str) -> i64 {
    name.bytes().fold(5381u32, |h, c| h.wrapping_mul(33) ^ c as u32) as i32 as i64
}

fn effect(doc: &Doc, r: &Ref) -> Result<Option<Effect>> {
    let Some(instance) = doc.ebx.resolve(r) else { return Ok(None) };
    let a: raw::Applier = ebx::from_instance(&doc.ebx, instance)?;
    let mode = Evaluation::from_name(&a.evaluation_type);
    Ok(Some(match instance.type_name.as_str() {
        "RtsMaxHealthChangeApplier" => Effect::MaxHealth(a.max_health_change),
        "RtsHealthRegenWhenIdleApplier" => Effect::RegenWhenIdle(a.health_regen_per_second),
        "RtsRateOfFireChangeApplier" => Effect::RateOfFire { weapon: a.weapon_name, change: a.rate_of_fire_change, mode },
        "RtsArmorRatingChangeApplier" => Effect::ArmorRating { amount: a.amount, mode },
        "RtsDamageRatingChangeApplier" => Effect::DamageRating { weapon: a.weapon_name, amount: a.amount, mode },
        "RtsMovementRateChangeApplier" => Effect::MovementRate { amount: a.movement_rate, mode },
        other => Effect::Other(other.to_owned()),
    }))
}

/// Each `RtsUnitUpgradeData` with what the blueprint wires to its `Unlocked` event.
fn unit_upgrades(doc: &Doc, squad_member: &dyn Fn(&Ref) -> Result<Option<SquadMember>>) -> Result<Vec<UnitUpgrade>> {
    let connections = match doc.ebx.instances.iter().find(|i| i.type_name.ends_with("Blueprint")) {
        Some(bp) => ebx::from_instance::<raw::Blueprint>(&doc.ebx, bp)?.event_connections,
        None => Vec::new(),
    };
    let mut upgrades = Vec::new();
    for (index, instance) in doc.ebx.instances.iter().enumerate().filter(|(_, i)| i.type_name == "RtsUnitUpgradeData") {
        let data: raw::UnitUpgradeData = ebx::from_instance(&doc.ebx, instance)?;
        let Some(upgrade) = doc.name(&data.upgrade) else { continue };
        let mut u = UnitUpgrade {
            upgrade,
            ability: doc.name(&data.ability_to_unlock),
            parts_add: data.parts_to_add,
            parts_remove: data.parts_to_remove,
            ..UnitUpgrade::default()
        };
        for c in connections.iter().filter(|c| c.source == Ref::Instance(index) && c.source_event.id == event_id("Unlocked")) {
            let Some(target) = doc.ebx.resolve(&c.target) else { continue };
            match target.type_name.as_str() {
                "RtsWeaponComponentData" => {
                    let names = ebx::from_instance::<raw::WeaponComponent>(&doc.ebx, target)?.weapon_names;
                    let list = if c.target_event.id == event_id("Disable") { &mut u.disable_weapons } else { &mut u.enable_weapons };
                    for name in names {
                        if !list.contains(&name) {
                            list.push(name);
                        }
                    }
                }
                "RtsChildSpawnEntityData" => {
                    let child: raw::ChildSpawn = ebx::from_instance(&doc.ebx, target)?;
                    if let Some(name) = doc.name(&child.child_entity_type) {
                        u.attachments.push((name, child.transform.trans.bevy()));
                    }
                }
                "RtsStructureUpgradeControllerData" => u.structure_stage = true,
                "RtsChangeSquadMembersEntityData" => {
                    for member in ebx::from_instance::<raw::ChangeSquadMembers>(&doc.ebx, target)?.squad_members {
                        u.squad.extend(squad_member(&member)?);
                    }
                }
                _ => {}
            }
        }
        upgrades.push(u);
    }
    Ok(upgrades)
}

impl UnitCatalog {
    /// Loads every blueprint listed by the faction blueprint collections, everything they produce or
    /// contain (squad members), and all generals.
    pub fn load(archive: &Archive) -> Result<Self> {
        let index = NameIndex::build(archive, &["_rts/", "staticdata/", "pathfinding/"])?;

        let mut factions = Vec::new();
        let mut pending: Vec<String> = Vec::new();
        for name in FACTION_COLLECTIONS {
            let doc = Doc::load(archive, &index, name)?;
            let collection: raw::BlueprintCollection = doc.first("RtsStaticBlueprintCollection")?.context("no blueprint collection")?;
            let mut units = doc.names(&collection.faction_units);
            units.sort();
            units.dedup();
            let player_powers = doc.names(&collection.player_power_weapon_blueprints);
            pending.extend(units.iter().chain(&player_powers).cloned());
            factions.push(FactionDef {
                faction: Faction::from_id(collection.faction_id).unwrap_or(Faction::Any),
                collection: name.to_owned(),
                units,
                player_powers,
                low_power_build_time_increase: None,
            });
        }

        // Player data per faction names its low-power penalty.
        let mut player_data: Vec<&String> =
            archive.ebx.keys().filter(|n| n.starts_with("staticdata/playerdata/") && n.ends_with("playerdata")).collect();
        player_data.sort();
        for name in player_data {
            let doc = Doc::load(archive, &index, name)?;
            let Some(player) = doc.first::<raw::PlayerData>("RtsPlayerData")? else { continue };
            let Some(penalty) = player.structure_power_penalty.as_ref().and_then(|r| doc.name(r)) else { continue };
            let penalty = Doc::load(archive, &index, &penalty)?.first::<raw::StructurePowerPenalty>("RtsStructurePowerPenalty")?;
            let faction = Faction::from_id(player.faction);
            if let (Some(penalty), Some(f)) = (penalty, factions.iter_mut().find(|f| Some(f.faction) == faction)) {
                f.low_power_build_time_increase = Some(penalty.percentage_build_time_increase);
            }
        }

        // Neutral map objects with an economy role: resource nodes and oil wells.
        let mut neutral: Vec<String> = Vec::new();
        for name in archive.ebx.keys().filter(|n| n.starts_with("_rts/art/neutral/")) {
            let bytes = archive.read_ebx(name)?;
            let has = |needle: &[u8]| bytes.windows(needle.len()).any(|w| w == needle);
            if has(b"RtsHarvestableResourceComponentData") || has(b"RtsOilZoneComponentData") {
                neutral.push(name.clone());
            }
        }
        neutral.sort();
        pending.extend(neutral.iter().cloned());

        let mut generals = Vec::new();
        let mut general_names: Vec<&String> =
            archive.ebx.keys().filter(|n| n.starts_with("staticdata/generals/") && !n.ends_with("_logic") && !n.ends_with("_hotkeys")).collect();
        general_names.sort();
        for name in general_names {
            let doc = Doc::load(archive, &index, name)?;
            let Some(g) = doc.first::<raw::General>("RtsGeneral")? else { continue };
            let custom_units: Vec<CustomUnit> = g
                .units
                .iter()
                .filter_map(|u| {
                    Some(CustomUnit {
                        factory: doc.name(&u.factory)?,
                        produced: doc.name(&u.unit_produced)?,
                        replaced: doc.name(&u.unit_replaced),
                        unlocked: u.unlocked,
                    })
                })
                .collect();
            pending.extend(custom_units.iter().map(|c| c.produced.clone()));
            generals.push(GeneralDef {
                id: name.clone(),
                server_name: g.server_name.filter(|s| !s.is_empty()),
                faction: Faction::from_id(g.faction),
                powers: doc.names(&g.general_powers),
                custom_units,
                icon: g.skins.into_iter().find_map(|s| s.general_icon),
            });
        }

        let mut units = BTreeMap::new();
        while let Some(id) = pending.pop() {
            if units.contains_key(&id) || !archive.ebx.contains_key(&id) {
                continue;
            }
            let doc = Doc::load(archive, &index, &id)?;
            let unit = parse_unit(&doc, &id).with_context(|| format!("reading {id}"))?;
            if let Some(p) = &unit.production {
                pending.extend(p.build_list.iter().map(|e| e.product.clone()));
            }
            pending.extend(unit.squad.iter().map(|m| m.unit.clone()));
            units.insert(id, unit);
        }

        let mut produced_by: Vec<(String, String)> =
            units.values().flat_map(|u| u.production.iter().flat_map(|p| &p.build_list).map(|e| (e.product.clone(), u.id.clone()))).collect();
        produced_by.extend(generals.iter().flat_map(|g| &g.custom_units).map(|c| (c.produced.clone(), c.factory.clone())));
        for (product, producer) in produced_by {
            if let Some(u) = units.get_mut(&product)
                && !u.built_by.contains(&producer)
            {
                u.built_by.push(producer);
            }
        }

        let mut upgrade_ids: Vec<&String> = units
            .values()
            .flat_map(|u| u.production.iter().flat_map(|p| &p.research).map(|r| &r.upgrade).chain(u.unit_upgrades.iter().map(|x| &x.upgrade)))
            .collect();
        upgrade_ids.sort();
        upgrade_ids.dedup();
        let mut upgrades = BTreeMap::new();
        for id in upgrade_ids.into_iter().filter(|id| archive.ebx.contains_key(*id)) {
            let doc = Doc::load(archive, &index, id)?;
            let u: raw::Upgrade = doc.first("RtsUpgrade")?.unwrap_or_default();
            let non_empty = |s: Option<String>| s.filter(|s| !s.is_empty());
            upgrades.insert(
                id.clone(),
                UpgradeDef {
                    id: id.clone(),
                    display_name_key: non_empty(u.display_name_id),
                    description_key: non_empty(u.tooltip_description),
                    notes_key: non_empty(u.gameplay_notes),
                    button_icon: non_empty(u.button_icon),
                },
            );
        }

        Ok(UnitCatalog { units, upgrades, neutral, factions, generals })
    }

    /// Parses further blueprints (a level's breakable props) into definitions, skipping any that
    /// are missing or not entities.
    pub fn load_blueprints(archive: &Archive, ids: &[String]) -> Result<BTreeMap<String, UnitDef>> {
        let index = NameIndex::build(archive, &["_rts/", "staticdata/", "pathfinding/"])?;
        let mut units = BTreeMap::new();
        for id in ids {
            if units.contains_key(id) || !archive.ebx.contains_key(id) {
                continue;
            }
            let doc = Doc::load(archive, &index, id)?;
            units.insert(id.clone(), parse_unit(&doc, id).with_context(|| format!("reading {id}"))?);
        }
        Ok(units)
    }

    pub fn upgrade(&self, id: &str) -> Option<&UpgradeDef> {
        self.upgrades.get(id)
    }

    pub fn unit(&self, id: &str) -> Option<&UnitDef> {
        self.units.get(id)
    }

    pub fn general(&self, id_or_server_name: &str) -> Option<&GeneralDef> {
        self.generals.iter().find(|g| g.id == id_or_server_name || g.server_name.as_deref() == Some(id_or_server_name))
    }

    pub fn faction(&self, faction: Faction) -> Option<&FactionDef> {
        self.factions.iter().find(|f| f.faction == faction)
    }

    /// What `producer` can build for a player using `general`: the producer's own list with the
    /// general's replacements and additions applied.
    ///
    /// Entries with `unlocked == false` start locked. The data has no explicit unlock rule; they
    /// look like tier-2 items unlocked by researching the producer's structure upgrade (e.g. the GLA
    /// war factory's Salvage/Toxin upgrade). That rule is a guess.
    pub fn build_options(&self, general: Option<&GeneralDef>, producer: &str) -> Vec<BuildOption> {
        let mut options: Vec<BuildOption> = self
            .unit(producer)
            .and_then(|u| u.production.as_ref())
            .map(|p| p.build_list.iter().map(|e| BuildOption { unit: e.product.clone(), unlocked: e.unlocked, from_general: false }).collect())
            .unwrap_or_default();
        for c in general.into_iter().flat_map(|g| &g.custom_units).filter(|c| c.factory == producer) {
            let option = BuildOption { unit: c.produced.clone(), unlocked: c.unlocked, from_general: true };
            match c.replaced.as_ref().and_then(|r| options.iter().position(|o| &o.unit == r)) {
                Some(i) => options[i] = option,
                None if !options.iter().any(|o| o.unit == c.produced) => options.push(option),
                None => {}
            }
        }
        options
    }
}

/// Damage of one hit. The data gives `DamageRating`, percentage `BonusDamage` per `DamageType`, and
/// the target's `Vulnerabilities` and `ArmorRating`, but not the formula. This applies a bonus when
/// the target is vulnerable to its type and ignores `ArmorRating`: a guess, not the game's rule.
pub fn estimate_damage(weapon: &WeaponDef, target: &Armor) -> f32 {
    let bonus: i64 = weapon.bonuses.iter().filter(|b| target.vulnerabilities.contains(&b.damage_type)).map(|b| b.bonus_percent).sum();
    weapon.damage as f32 * (1.0 + bonus as f32 / 100.0)
}

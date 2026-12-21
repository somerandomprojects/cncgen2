//! Player-ability assets (`staticdata/playerdata/playerability/**`) classified into the behaviour
//! the game runs for them.

use crate::ebx::{self, Ebx, Ref};
use crate::fb::Archive;
use crate::num::{Num, Vec3n, n};

pub use crate::player_ability::{AbilityData, Deployment};
use crate::player_ability::{AoeData, ApplierData, BandData, ExplosionData, ShotData, WeaponData};

/// Seconds an ability takes to recharge after firing (the data has milliseconds).
pub fn recharge(data: &AbilityData) -> Num {
    n(data.recharge_time) / Num::int(1000)
}

/// Seconds between targeting an ability and its effect (the data has milliseconds).
pub fn delay(data: &AbilityData) -> Num {
    n(data.delay_before_activation) / Num::int(1000)
}

impl From<BandData> for DamageBand {
    fn from(b: BandData) -> Self {
        DamageBand { damage: n(b.damage), range: n(b.range) }
    }
}

/// Fraction of the damage dealt within a fraction of the radius.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DamageBand {
    pub damage: Num,
    pub range: Num,
}

/// A projectile of a weapon power with what its blueprint says about it.
#[derive(Debug, Clone, Default)]
pub struct Shot {
    /// Where it starts relative to the target, Bevy space.
    pub offset: Vec3n,
    /// m/s.
    pub speed: Num,
    /// Seconds after the strike arrives that it launches.
    pub delay: Num,
    /// The projectile blueprint's EBX name (its mesh, trail and detonation are read from it).
    pub blueprint: Option<String>,
    /// Art path of the projectile's mesh (`<path>_mesh`), when the blueprint has one.
    pub art: Option<String>,
    /// Splash radius of its explosion.
    pub splash: Num,
}

/// What a status applier does to the units it touches, for its duration.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum StatusEffect {
    /// Can't move or fire (EMP, cyber attacks, sabotage).
    Disable,
    /// Can't fire.
    AttackLock,
    /// Sight and weapon range cut to this many metres.
    Blind(Num),
    /// Damage dealt multiplied.
    DamageMult(Num),
    /// Damage taken multiplied.
    ArmorMult(Num),
    SpeedMult(Num),
    /// Health per second.
    Regen(Num),
    /// Damage per second.
    Burn(Num),
    /// Not targetable by enemies.
    Cloak,
}

/// Whom an area power affects.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Affects {
    Allies,
    Enemies,
}

/// A status effect and its seconds.
pub type Timed = (StatusEffect, Num);

/// The gameplay a power runs; built from its class and data, with names deciding only where the
/// behaviour lives in script graphs the data doesn't describe. Distances are metres, times seconds.
#[derive(Debug, Clone)]
pub enum Behaviour {
    /// Projectiles fall from the sky onto the target; `damage` is split across them.
    Bombard { shots: Vec<Shot>, damage: Num, radius: Num, effects: Vec<Timed> },
    /// Aircraft fly over the target and drop bombs.
    AirRaid { aircraft: Option<String>, count: u32, damage: Num, bands: Vec<DamageBand>, radius: Num, time_to_target: Num, line: bool },
    /// A lingering area that applies status effects (and optionally damage) while it lasts.
    Area { affects: Affects, radius: Num, persistence: Num, effects: Vec<Timed>, damage: Num },
    /// A drone circles the target, revealing it and optionally attacking.
    Drone { art: Option<String>, radius: Num, duration: Num, dps: Num },
    /// Units (blueprint base names) are delivered at the target.
    Deploy { units: Vec<(String, u32)> },
    /// Superweapon: a huge strike, then lingering damage.
    Superweapon { shots: Vec<Shot>, damage: Num, radius: Num, dot: Num, dot_duration: Num, sub_radius: Num, sub_damage: Num },
}

/// One level of a power.
#[derive(Debug, Clone)]
pub struct Tier {
    pub ebx: String,
    pub data: AbilityData,
    /// Seconds to recharge after firing.
    pub recharge: Num,
    /// Seconds between targeting and the effect.
    pub delay: Num,
    pub behaviour: Behaviour,
}

/// The ability fields of a player-ability asset, without classifying its behaviour.
pub fn ability_data(archive: &Archive, ebx_name: &str) -> anyhow::Result<AbilityData> {
    read_ability(archive, ebx_name).map(|(_, data)| data)
}

fn read_ability(archive: &Archive, ebx_name: &str) -> anyhow::Result<(Ebx, AbilityData)> {
    let asset = Ebx::parse(&archive.read_ebx(ebx_name)?)?;
    let instance = asset
        .instances
        .iter()
        .find(|i| i.type_name.starts_with("RtsPlayer") && i.type_name.ends_with("Ability"))
        .ok_or_else(|| anyhow::anyhow!("{ebx_name} has no player ability"))?;
    let data: AbilityData = ebx::from_instance(&asset, instance)?;
    Ok((asset, data))
}

/// `<base>_weapon_lvlNN`, `<base>_weapon` or `<base>_weaponcontainer` next to the ability.
fn weapon_container(archive: &Archive, ebx_name: &str) -> Option<String> {
    let (base, tier) = split_tier(ebx_name);
    let mut candidates = vec![format!("{base}_weaponcontainer"), format!("{base}_weapon")];
    if let Some(t) = tier {
        candidates.insert(0, format!("{base}_weapon_lvl{t:02}"));
    }
    candidates.into_iter().find(|c| archive.ebx.contains_key(c))
}

/// `foo_lvl02` → (`foo`, Some(2)).
pub fn split_tier(ebx_name: &str) -> (&str, Option<u32>) {
    match ebx_name.rsplit_once("_lvl") {
        Some((base, n)) if n.len() == 2 => (base, n.parse().ok()),
        _ => (ebx_name, None),
    }
}

fn read_shots(archive: &Archive, container: &str) -> Vec<Shot> {
    let Ok(asset) = archive.read_ebx(container).and_then(|d| Ebx::parse(&d)) else {
        return Vec::new();
    };
    let weapon: Option<WeaponData> = asset.read_first("RtsWeaponData").and_then(Result::ok);
    let refs = match weapon {
        Some(w) => w.shots,
        // Superweapon containers list their shots without a weapon wrapper.
        None => asset
            .instances
            .iter()
            .enumerate()
            .filter(|(_, i)| i.type_name == "RtsPlayerPowerWeaponConfigData")
            .map(|(i, _)| Ref::Instance(i))
            .collect(),
    };
    refs.iter()
        .filter_map(|r| asset.read_ref::<ShotData>(r)?.ok())
        .map(|data| {
            let (blueprint, art, splash) = projectile(archive, &data.weapon_blueprint_name);
            Shot {
                offset: Vec3n::from_vec3(data.initial_position.bevy()),
                speed: n(data.initial_speed),
                delay: n(data.spawn_delay),
                blueprint,
                art,
                splash,
            }
        })
        .collect()
}

/// EBX name, mesh art path and explosion radius of a projectile blueprint.
fn projectile(archive: &Archive, blueprint: &str) -> (Option<String>, Option<String>, Num) {
    let lower = blueprint.to_ascii_lowercase();
    // Some blueprint names point at a VFX folder while the asset lives with the structure's art.
    let name = if archive.ebx.contains_key(&lower) {
        Some(lower)
    } else {
        let file = lower.rsplit('/').next().unwrap_or(&lower).to_owned();
        archive.ebx.keys().find(|k| k.ends_with(&format!("/{file}"))).cloned()
    };
    let Some(name) = name else { return (None, None, Num::ZERO) };
    let art = archive.res.contains_key(&format!("{name}_mesh")).then(|| name.clone());
    let splash = archive
        .read_ebx(&name)
        .and_then(|d| Ebx::parse(&d))
        .ok()
        .and_then(|asset| asset.read_first::<ExplosionData>("ExplosionEntityData")?.ok())
        .map_or(Num::ZERO, |e| n(e.shockwave_radius).max(n(e.blast_radius)));
    (Some(name), art, splash)
}

fn appliers(asset: &Ebx, aoe: &AoeData) -> Vec<Timed> {
    aoe.effect_appliers
        .iter()
        .filter_map(|r| asset.read_ref::<ApplierData>(r)?.ok())
        .filter_map(|a| {
            let effect = match a.class.as_str() {
                "RtsDOTApplier" => StatusEffect::Burn(n(a.damage) / n(a.frequency).max(Num::ratio(1, 10))),
                "RtsHealthRegenWhenIdleApplier" => StatusEffect::Regen(n(a.health_regen_per_second)),
                "RtsMovementRateChangeApplier" => StatusEffect::SpeedMult(n(a.movement_rate)),
                "RtsDamageRatingChangeApplier" => StatusEffect::DamageMult(n(a.amount)),
                "RtsAwarenessChangeApplier" => StatusEffect::Blind(n(a.override_range)),
                "RtsAttackLockModifyApplier" => StatusEffect::AttackLock,
                // Build speed has no counterpart in this prototype yet.
                _ => return None,
            };
            Some((effect, n(a.duration).max(Num::ONE)))
        })
        .collect()
}

/// Faction prefix of an ability path (`eu`, `apa`, `gla`).
fn faction_dir(ebx_name: &str) -> &str {
    ebx_name.split('/').nth(3).unwrap_or("")
}

/// Fallback damage for weapon powers whose numbers live in their (stripped) weapon specs:
/// a mid-tier strike that grows with the power's level.
fn tier_damage(tier: Option<u32>) -> Num {
    Num::int(300) + Num::int(150) * Num::from_int(i64::from(tier.unwrap_or(1).saturating_sub(1)))
}

/// Builds the behaviour of one ability asset.
pub fn load_tier(archive: &Archive, ebx_name: &str) -> anyhow::Result<Tier> {
    let (asset, data) = read_ability(archive, ebx_name)?;
    let (base, tier) = split_tier(ebx_name);
    let short = base.rsplit('/').next().unwrap_or(base).split("playerability_").nth(1).unwrap_or(base).to_owned();
    let aoe: Option<AoeData> = data.aoe.as_ref().and_then(|r| asset.read_ref(r)?.ok());
    let radius = n(data.radius).max(Num::int(5));
    let level = tier.unwrap_or(1);
    let shots = || weapon_container(archive, ebx_name).map(|c| read_shots(archive, &c)).unwrap_or_default();
    let effects = aoe.as_ref().map(|a| appliers(&asset, a)).unwrap_or_default();
    let persistence = aoe.as_ref().map_or(Num::ZERO, |a| n(a.persistence));
    let lvl = Num::from_int(i64::from(level));

    let behaviour = match data.class.as_str() {
        "RtsPlayerSuperweaponAbility" | "RtsPlayerOrbitalColliderAbility" => Behaviour::Superweapon {
            shots: shots(),
            damage: n(data.main_damage).max(Num::int(500)),
            radius,
            dot: n(data.dot_base_damage),
            dot_duration: n(data.dot_duration),
            sub_radius: n(data.sub_reticule_radius),
            sub_damage: n(data.sub_reticule_base_damage),
        },
        "RtsPlayerAirRaidAbility" => Behaviour::AirRaid {
            aircraft: aircraft(archive, faction_dir(ebx_name), "airbomber_airraid"),
            count: data.number_of_bombers.max(1),
            damage: n(data.base_damage),
            bands: aoe.map(|a| a.damage_bands.into_iter().map(DamageBand::from).collect()).unwrap_or_default(),
            radius,
            time_to_target: n(data.time_to_target).max(Num::ONE),
            line: false,
        },
        "RtsPlayerUAVSpyDroneAbility" => Behaviour::Drone {
            art: drone_art(archive, &short, tier),
            radius,
            duration: n(data.duration).max(Num::int(10)),
            // Reaper drones are armed; the plain spy drone only watches.
            dps: if short.starts_with("reaper") { Num::int(20) * lvl } else { Num::ZERO },
        },
        "RtsPlayerDeploymentAbility" => Behaviour::Deploy { units: deployment_units(&short, &data.deployments) },
        "RtsPlayerTargetedWeaponAbility" => {
            let damage = if n(data.damage) > Num::ZERO { n(data.damage) } else { tier_damage(tier) };
            let mut effects = Vec::new();
            // Effects the scripts add on top of the weapon.
            match short.as_str() {
                "emp_payload" => effects.push((StatusEffect::Disable, Num::int(10))),
                "sandstorm" => {
                    effects.push((StatusEffect::Blind(Num::int(10)), Num::int(8)));
                    effects.push((StatusEffect::Burn(Num::int(10) * lvl), Num::int(8)));
                }
                "infernoartillery" => effects.push((StatusEffect::Burn(Num::int(15) * lvl), Num::int(6))),
                _ => {}
            }
            Behaviour::Bombard { shots: shots(), damage, radius, effects }
        }
        "RtsPlayerTargetedAOEAbility" => match aoe.as_ref().map(|a| a.class.as_str()) {
            Some("RtsWeaponAbilitySphereDamage") => Behaviour::Bombard {
                shots: shots(),
                damage: if n(data.base_damage) > Num::ZERO { n(data.base_damage) } else { tier_damage(tier) },
                radius: aoe.as_ref().map_or(radius, |a| n(a.radius).max(radius)),
                effects: Vec::new(),
            },
            _ => area_power(&short, radius, persistence, effects, level),
        },
        // Generic targeted abilities keep their gameplay in script graphs; map them by name.
        _ => scripted_power(archive, &short, ebx_name, radius, level, &data),
    };
    let (recharge, delay) = (recharge(&data), delay(&data));
    Ok(Tier { ebx: ebx_name.to_owned(), data, recharge, delay, behaviour })
}

/// Area powers: data appliers where present, otherwise the documented effect of the power.
fn area_power(short: &str, radius: Num, persistence: Num, effects: Vec<Timed>, level: u32) -> Behaviour {
    let persistence = persistence.max(Num::ONE);
    let lvl = Num::from_int(i64::from(level));
    let (affects, effects) = match short {
        // EU Classic: hacks enemy vehicles and defences in the area, shutting them down.
        "cybercommand" => (Affects::Enemies, vec![(StatusEffect::Disable, persistence)]),
        // EU Rapid Assault: shields friendly units, halving damage taken.
        "bulwark" => (Affects::Allies, vec![(StatusEffect::ArmorMult(Num::ONE - Num::ratio(15, 100) * (Num::ONE + lvl)), persistence)]),
        // APA Urban: tear gas stops enemies from attacking and blinds them.
        "teargas" if effects.is_empty() => {
            (Affects::Enemies, vec![(StatusEffect::AttackLock, Num::int(3)), (StatusEffect::Blind(Num::int(5)), Num::int(3))])
        }
        "gpsscrambler" | "whitephosphorous" | "teargas" => (Affects::Enemies, effects),
        _ => (Affects::Allies, effects),
    };
    Behaviour::Area { affects, radius, persistence, effects, damage: Num::ZERO }
}

/// Powers whose gameplay is defined by script graphs, mapped from their names and descriptions.
fn scripted_power(archive: &Archive, short: &str, ebx_name: &str, radius: Num, level: u32, data: &AbilityData) -> Behaviour {
    let faction = faction_dir(ebx_name);
    let lvl = Num::from_int(i64::from(level));
    let area = |affects, effects: Vec<Timed>, persistence: Num, damage: Num| Behaviour::Area { affects, radius, persistence, effects, damage };
    match short {
        // Tiered air raid: the base air raid's bombers, one more per level.
        "airraid" | "carpetbombing" => {
            let base =
                read_ability(archive, &format!("staticdata/playerdata/playerability/{faction}/{faction}_playerability_airraid")).ok().map(|(_, d)| d);
            Behaviour::AirRaid {
                aircraft: aircraft(archive, faction, "airbomber_airraid"),
                count: base.as_ref().map_or(3, |b| b.number_of_bombers) + level - 1 + u32::from(short == "carpetbombing") * 2,
                damage: base.as_ref().map_or(Num::int(320), |b| n(b.base_damage)),
                bands: vec![DamageBand { damage: Num::ONE, range: Num::ratio(3, 4) }, DamageBand { damage: Num::HALF, range: Num::ratio(1, 4) }],
                radius,
                time_to_target: Num::int(3),
                line: short == "carpetbombing",
            }
        }
        "spysorties" | "hordesurveillance" | "sortie" => Behaviour::Drone {
            art: aircraft(archive, faction, if short == "sortie" { "airfighter_sortie2" } else { "airfighter_spysortie2" }),
            radius: radius.max(Num::int(30)),
            duration: Num::int(15),
            dps: if short == "sortie" { Num::int(40) } else { Num::ZERO },
        },
        // GLA Toxin: a cloud that poisons everything in it.
        "toxinbomb" => area(
            Affects::Enemies,
            vec![(StatusEffect::Burn(Num::int(15) + Num::int(10) * lvl), Num::int(4))],
            Num::int(8) + Num::TWO * lvl,
            Num::ZERO,
        ),
        // GLA Engineer: friendly units become invisible to the enemy.
        "stealthfield" => area(Affects::Allies, vec![(StatusEffect::Cloak, Num::int(10) + Num::int(5) * lvl)], Num::ONE, Num::ZERO),
        // APA Espionage: enemies lose track of targets.
        "misdirection" => area(
            Affects::Enemies,
            vec![(StatusEffect::Blind(Num::int(5)), Num::int(5) + Num::int(3) * lvl), (StatusEffect::AttackLock, Num::TWO + lvl)],
            Num::ONE,
            Num::ZERO,
        ),
        "sabotage" => area(Affects::Enemies, vec![(StatusEffect::Disable, Num::int(20))], Num::ONE, Num::ZERO),
        "inspiration" | "transmitthemessage" => {
            let boost = Num::ratio(5, 4);
            area(
                Affects::Allies,
                vec![(StatusEffect::DamageMult(boost), Num::int(15)), (StatusEffect::SpeedMult(boost), Num::int(15))],
                Num::ONE,
                Num::ZERO,
            )
        }
        "flaktrap" => area(Affects::Enemies, Vec::new(), Num::ONE, tier_damage(Some(level)) * Num::HALF),
        "nuclearliberation" | "crackthesky" => Behaviour::Superweapon {
            shots: Vec::new(),
            damage: Num::int(800),
            radius,
            dot: Num::int(20),
            dot_duration: Num::int(6),
            sub_radius: Num::ZERO,
            sub_damage: Num::ZERO,
        },
        // Unknown scripted power: a modest strike so the button still does something sensible.
        _ => Behaviour::Bombard {
            shots: Vec::new(),
            damage: tier_damage(Some(level)) * Num::HALF,
            radius,
            effects: if n(data.duration) > Num::ZERO { vec![(StatusEffect::Disable, n(data.duration))] } else { Vec::new() },
        },
    }
}

/// Art of a faction's power aircraft, e.g. `_rts/art/_eur/eu_airbomber/eu_airbomber_airraid`.
fn aircraft(archive: &Archive, faction: &str, kind: &str) -> Option<String> {
    let (dir, prefix) = match faction {
        "eu" => ("_eur", "eu"),
        "apa" => ("_asia", "au"),
        _ => return None,
    };
    let folder = kind.split('_').next().unwrap_or(kind);
    let path = format!("_rts/art/{dir}/{prefix}_{folder}/{prefix}_{kind}");
    archive.res.contains_key(&format!("{path}_mesh")).then_some(path)
}

fn drone_art(archive: &Archive, short: &str, tier: Option<u32>) -> Option<String> {
    let name = match (short.starts_with("reaper"), tier) {
        (true, Some(t)) if t > 1 => format!("eu_reaperdrone_l{t}"),
        (true, _) => "eu_reaperdrone".to_owned(),
        _ => "eu_spydrone".to_owned(),
    };
    let path = format!("_rts/art/_eur/eu_spydrone/{name}");
    archive.res.contains_key(&format!("{path}_mesh")).then_some(path)
}

/// The deployment entries carry only counts in this build; the unit types follow the power names.
fn deployment_units(short: &str, deployments: &[Deployment]) -> Vec<(String, u32)> {
    // Unit blueprint base names, resolved against the catalog when deploying.
    let kinds: &[&str] = match short {
        "deploystriketeam" => &["eu_riflesoldiersquad", "eu_apc", "eu_rocketsoldiersquad"],
        "deployrailguntanks" => &["eu_heavyrailguntank"],
        "deployarmor" => &["au_mediumguntank"],
        "deployattackhelos" => &["au_lightgunhelo"],
        "deploytechnicals" => &["gu_lightreconvehicle"],
        "powertothepeople" => &["au_riflesoldiersquad"],
        _ => &[],
    };
    kinds.iter().enumerate().map(|(i, k)| ((*k).to_owned(), deployments.get(i).map_or(2, |d| d.number_to_deploy.max(1)))).collect()
}

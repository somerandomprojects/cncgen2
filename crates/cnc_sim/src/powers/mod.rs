//! General powers: each player's general's signature power (upgrading through its three tiers
//! with rank) plus the faction's shared powers, driven by the game's player-ability data.
//! Superweapon powers follow their structures instead of the general's rank (see [`superweapon`]).
//! Powers are fired by command; aiming them is the view's.

pub mod data;
pub mod effects;
mod superweapon;

use bevy::prelude::*;

use crate::num::{Num, Vec2n, Vec3n, n};
use crate::pose::Pose;

use self::data::{Behaviour, Tier, load_tier, split_tier};
use super::players::MatchSetup;
use super::players::Players;
use super::players::{Experience, rank_of};
use super::units::{PlayerId, Structure, Unit};
use super::upgrades::Researched;
use super::{GameData, SimTick, Step, TICK_HZ, ticks};
use crate::blueprint::Faction;
use crate::ebx::{Ebx, Ref};

pub use self::effects::{Area, Waiting};
pub use self::superweapon::Superweapon;

/// General rank at which each tier of the signature power becomes available.
const TIER_RANKS: [u32; 3] = [1, 3, 5];
/// Most powers the HUD shows.
const SLOTS: usize = 6;
/// "Pierce Baffle": lets player powers into the enemy's exclusion zones. The data names the
/// upgrade but wires it to nothing, so it is recognised by id.
const PIERCE_BAFFLE: &str = "staticdata/upgradedata/shared/shared_playerpowerpenetration";

/// One power slot as the HUD shows it; fields follow the tier available at the current rank.
pub struct Power {
    pub name: String,
    pub description: String,
    pub icon: Option<String>,
    /// Greyed-out art shown while recharging or locked.
    pub icon_disabled: Option<String>,
    /// Seconds.
    pub recharge: Num,
    /// General rank needed for the shown tier.
    pub rank: u32,
    /// Ticks until ready again.
    cooldown: u64,
    /// A superweapon (`SuperWeaponAbility`): enabled by owning a finished structure that unlocks
    /// it, recharging on that structure's countdown rather than with the general's rank.
    pub superweapon: bool,
    /// Structure blueprint whose `AbilityToUnlock` is this power.
    pub structure: Option<String>,
    /// Finished structures the player owns that enable this power.
    pub structures: u32,
    tiers: Vec<Tier>,
    /// Rank needed for each tier.
    unlocks: Vec<u32>,
    /// Index into `tiers` currently shown.
    current: u32,
}

impl Power {
    pub fn ready(&self, rank: u32) -> bool {
        let unlocked = if self.superweapon { self.structures > 0 } else { rank >= self.rank };
        unlocked && self.cooldown == 0
    }

    /// Seconds until ready again.
    pub fn cooldown(&self) -> Num {
        Num::from_int(self.cooldown as i64) / Num::int(TICK_HZ as i32)
    }

    /// Whether `ebx` (an ability asset name) is one of this power's tiers.
    fn grants(&self, ebx: &str) -> bool {
        self.tiers.iter().any(|t| t.ebx == ebx)
    }

    pub fn tier(&self) -> &Tier {
        &self.tiers[self.current as usize]
    }

    /// Shows the best tier unlocked at `rank` (or the first, locked, below its rank).
    fn update_tier(&mut self, data: &GameData, rank: u32) {
        self.current = self.unlocks.iter().rposition(|&r| r <= rank).map_or(0, |i| i as u32);
        let tier = &self.tiers[self.current as usize];
        let text = |key: &Option<String>| key.as_deref().and_then(|k| data.strings.get(k)).unwrap_or_default().to_owned();
        self.name = text(&tier.data.name_key);
        if self.name.is_empty() {
            self.name = tier.ebx.rsplit('/').next().unwrap_or(&tier.ebx).to_owned();
        }
        self.description = text(&tier.data.description_key);
        self.icon = tier.data.button_image.clone();
        self.icon_disabled = tier.data.button_background_image.clone();
        self.recharge = tier.recharge.max(Num::ONE);
        self.rank = self.unlocks[self.current as usize];
    }
}

/// Each player's power slots, by [`PlayerId::index`].
#[derive(Resource)]
pub struct Powers {
    lists: [Vec<Power>; super::players::SLOTS],
    shown_rank: [u32; super::players::SLOTS],
}

impl Default for Powers {
    fn default() -> Self {
        Powers { lists: std::array::from_fn(|_| Vec::new()), shown_rank: [0; super::players::SLOTS] }
    }
}

impl Powers {
    /// A player's power slots, as the HUD shows them.
    pub fn of(&self, player: PlayerId) -> &[Power] {
        &self.lists[player.index()]
    }

    /// Every player's slots, with their player.
    fn slots_mut(&mut self) -> impl Iterator<Item = (PlayerId, &mut Power)> {
        self.lists.iter_mut().enumerate().flat_map(|(i, list)| list.iter_mut().map(move |p| (PlayerId(i as u8), p)))
    }
}

/// A power fired at a point by a team.
#[derive(Message, Clone)]
pub struct Launch {
    pub behaviour: Behaviour,
    /// The ability asset fired.
    pub ability: String,
    pub at: Vec3n,
    pub team: PlayerId,
    /// Seconds between targeting and the effect.
    pub delay: Num,
}

pub fn plugin(app: &mut App) {
    app.init_resource::<Powers>()
        .add_message::<Launch>()
        .add_systems(Startup, load_powers.after(MatchSetup))
        .add_systems(FixedUpdate, demo_power.in_set(Step::Input))
        .add_systems(FixedUpdate, (track_rank, recharge).in_set(Step::Combat))
        .add_plugins((effects::plugin, superweapon::plugin));
}

#[derive(serde::Deserialize, Default)]
#[serde(rename_all = "PascalCase", default)]
struct PowerSetData {
    powers: Vec<Option<Ref>>,
}

#[derive(serde::Deserialize, Default)]
#[serde(rename_all = "PascalCase", default)]
struct PlayerData {
    faction: i64,
    player_ability_set: Option<Ref>,
}

/// EBX names of the abilities a list of references points at.
fn import_names(index: &crate::blueprint::NameIndex, refs: &[Option<Ref>]) -> Vec<String> {
    refs.iter().flatten().filter_map(|r| index.get(r.file()?)).map(str::to_owned).collect()
}

/// The first player of the lineup, which the testing switches below apply to.
const FIRST: PlayerId = PlayerId(0);

/// A player's general: for the first player, `CNC_GENERAL=<id substring>` picks one (for testing);
/// else the one the mode set up.
fn player_general<'a>(data: &'a GameData, players: &Players, player: PlayerId) -> Option<&'a crate::blueprint::GeneralDef> {
    match std::env::var("CNC_GENERAL") {
        Ok(w) if player == FIRST => data.catalog.generals.iter().find(|g| g.id.contains(w.as_str())),
        _ => players.general(data, player),
    }
}

fn load_powers(mut powers: ResMut<Powers>, data: Res<GameData>, players: Res<Players>) {
    for player in players.ids() {
        match build_slots(&data, &players, player) {
            Ok(list) => powers.lists[player.index()] = list,
            Err(e) => warn!("general powers of {player:?}: {e:#}"),
        }
    }
    let rank = rank_of(0);
    for player in players.ids() {
        for p in &mut powers.lists[player.index()] {
            p.update_tier(&data, rank);
        }
        powers.shown_rank[player.index()] = rank;
    }
    let first = &mut powers.lists[FIRST.index()];
    // `CNC_DEMO_ABILITY=<ebx name suffix>` puts any ability (e.g. ones outside the faction sets)
    // in slot 0, for testing every behaviour.
    if let Ok(want) = std::env::var("CNC_DEMO_ABILITY") {
        let found = data
            .archive
            .ebx
            .keys()
            .filter(|n| n.starts_with("staticdata/playerdata/playerability/") && n.ends_with(want.as_str()))
            .min_by_key(|n| n.len())
            .cloned();
        match found.map(|n| load_tier(&data.archive, &n)) {
            Some(Ok(tier)) => {
                info!("demo ability {} -> {:?}", tier.ebx, tier.behaviour);
                let mut power = Power::new(&data, vec![tier], vec![1]);
                power.update_tier(&data, rank);
                if first.is_empty() {
                    first.push(power);
                } else {
                    first[0] = power;
                }
            }
            Some(Err(e)) => warn!("demo ability {want}: {e:#}"),
            None => warn!("demo ability {want}: not found"),
        }
    }
    if std::env::var_os("CNC_DUMP_POWERS").is_some() {
        for (i, p) in first.iter().enumerate() {
            for (tier, rank) in p.tiers.iter().zip(&p.unlocks) {
                info!("power slot {i} rank {rank}: {} -> {:?}", tier.ebx, tier.behaviour);
            }
        }
    }
}

/// Slot 0: the general's signature power, one tier per rank step. Then the faction's own
/// powers from its player-ability set, leaving out other generals' signature powers.
fn build_slots(data: &GameData, players: &Players, player: PlayerId) -> anyhow::Result<Vec<Power>> {
    let general = player_general(data, players, player).ok_or_else(|| anyhow::anyhow!("no general"))?;
    let index = crate::blueprint::NameIndex::build(&data.archive, &["staticdata/playerdata/"])?;
    let signature = &general.powers;

    let mut list = Vec::new();
    let tiers: Vec<Tier> = signature.iter().filter_map(|n| load_tier(&data.archive, n).map_err(|e| warn!("power {n}: {e:#}")).ok()).collect();
    if !tiers.is_empty() {
        let unlocks = (0..tiers.len()).map(|i| TIER_RANKS.get(i).copied().unwrap_or(TIER_RANKS[2])).collect();
        list.push(Power::new(data, tiers, unlocks));
    }

    // Every general's signature power, so the faction set's leftovers are the shared powers.
    let mut signatures = std::collections::BTreeSet::new();
    for g in &data.catalog.generals {
        for p in &g.powers {
            signatures.insert(split_tier(p).0.to_owned());
        }
    }
    let faction = general.faction.unwrap_or(players.faction(player));
    let mut shared: Vec<(String, Vec<String>)> = Vec::new();
    let set = faction_powers(data, &index, faction)?;
    // `x_e3trailer` / `x_lvl01_singleshot` are trailer/script variants of another entry in the set.
    let variant = |n: &str| set.iter().any(|o| o.len() < n.len() && n.starts_with(o.as_str()) && n.as_bytes()[o.len()] == b'_');
    for name in set.iter().filter(|n| !variant(n)).cloned() {
        let base = split_tier(&name).0.to_owned();
        if signatures.contains(&base) {
            continue;
        }
        match shared.iter_mut().find(|(b, _)| *b == base) {
            Some((_, tiers)) => tiers.push(name),
            None => shared.push((base, vec![name])),
        }
    }
    let mut extra: Vec<Power> = Vec::new();
    for (_, names) in shared {
        let tiers: Vec<Tier> = names.iter().filter_map(|n| load_tier(&data.archive, n).map_err(|e| warn!("power {n}: {e:#}")).ok()).collect();
        if tiers.is_empty() {
            continue;
        }
        let unlocks = (0..tiers.len() as u32).map(|i| 2 + i).collect();
        extra.push(Power::new(data, tiers, unlocks));
    }
    // Shared powers unlock one rank apart after the signature power, in set order; the
    // superweapon always keeps the last slot.
    let (supers, mut regular): (Vec<Power>, Vec<Power>) = extra.into_iter().partition(|p| p.superweapon);
    regular.truncate(SLOTS.saturating_sub(list.len() + supers.len().min(1)));
    let top_rank = TIER_RANKS[2];
    for (i, p) in (0..).zip(regular.iter_mut()) {
        let step = (2 + i).min(top_rank - 1);
        (0..).zip(p.unlocks.iter_mut()).for_each(|(t, u)| *u = step + t);
    }
    list.extend(regular);
    list.extend(supers);
    list.truncate(SLOTS);
    Ok(list)
}

/// Abilities in the faction's player-ability set (`staticdata/playerdata/<faction>playerdata`).
fn faction_powers(data: &GameData, index: &crate::blueprint::NameIndex, faction: Faction) -> anyhow::Result<Vec<String>> {
    let id = match faction {
        Faction::Eu => 3,
        Faction::Apa => 2,
        Faction::Gla => 4,
        _ => return Ok(Vec::new()),
    };
    for name in data.archive.ebx.keys().filter(|n| n.starts_with("staticdata/playerdata/") && n.ends_with("playerdata")) {
        let asset = Ebx::parse(&data.archive.read_ebx(name)?)?;
        let Some(Ok(player)) = asset.read_first::<PlayerData>("RtsPlayerData") else {
            continue;
        };
        if player.faction != id {
            continue;
        }
        let Some(file) = player.player_ability_set.as_ref().and_then(Ref::file) else {
            continue;
        };
        let Some(set_name) = index.get(file) else {
            continue;
        };
        let set_asset = Ebx::parse(&data.archive.read_ebx(set_name)?)?;
        let set: PowerSetData = set_asset.read_first("RtsPlayerAbilitySet").ok_or_else(|| anyhow::anyhow!("{set_name} is not a power set"))??;
        return Ok(import_names(index, &set.powers));
    }
    Ok(Vec::new())
}

impl Power {
    fn new(data: &GameData, tiers: Vec<Tier>, unlocks: Vec<u32>) -> Self {
        let superweapon = tiers[0].data.super_weapon_ability;
        let structure = data
            .catalog
            .units
            .values()
            .find(|u| u.superweapon.as_ref().and_then(|s| s.ability.as_deref()).is_some_and(|a| tiers.iter().any(|t| t.ebx == a)))
            .map(|u| u.id.clone());
        Power {
            name: String::new(),
            description: String::new(),
            icon: None,
            icon_disabled: None,
            recharge: Num::ONE,
            rank: unlocks[0],
            cooldown: 0,
            superweapon,
            structure,
            structures: 0,
            tiers,
            unlocks,
            current: 0,
        }
    }
}

/// Powers upgrade to their next tier when the general ranks up.
fn track_rank(mut powers: ResMut<Powers>, experience: Res<Experience>, data: Res<GameData>, players: Res<Players>) {
    for player in players.ids().map(PlayerId::index) {
        let rank = rank_of(experience.0[player]);
        if rank == powers.shown_rank[player] {
            continue;
        }
        powers.shown_rank[player] = rank;
        for p in &mut powers.lists[player] {
            p.update_tier(&data, rank);
        }
    }
}

/// Fires `player`'s power in HUD slot `slot` at `at`. A player's own command (`checked`) fires
/// only a ready power outside the enemy's exclusion zones; the host's fires any slot.
#[allow(clippy::too_many_arguments)]
pub fn fire_command(
    In((player, slot, at, checked)): In<(PlayerId, u32, Vec3n, bool)>,
    mut powers: ResMut<Powers>,
    experience: Res<Experience>,
    data: Res<GameData>,
    researched: Res<Researched>,
    players: Res<Players>,
    structures: Query<(&Pose, &PlayerId, &Unit), With<Structure>>,
    mut launch: MessageWriter<Launch>,
) {
    let Some(power) = powers.lists[player.index()].get(slot as usize) else { return warn!("{player:?} has no power in slot {slot}") };
    if checked
        && (!power.ready(rank_of(experience.0[player.index()]))
            || baffled(at.xz(), &exclusion_zones(&data, &researched, &players, player, &structures)))
    {
        return;
    }
    fire(&mut powers, player, slot, at, &mut launch);
}

fn fire(powers: &mut Powers, player: PlayerId, index: u32, at: Vec3n, launch: &mut MessageWriter<Launch>) {
    let power = &mut powers.lists[player.index()][index as usize];
    // A superweapon's countdown lives on the structure that fires.
    if !power.superweapon {
        power.cooldown = ticks(power.recharge);
    }
    let tier = power.tier();
    launch.write(Launch { behaviour: tier.behaviour.clone(), ability: tier.ebx.clone(), at, team: player, delay: tier.delay });
}

/// Whether `at` lies inside one of the exclusion zones (centre, radius).
pub fn baffled(at: Vec2n, zones: &[(Vec2n, Num)]) -> bool {
    zones.iter().any(|(centre, radius)| centre.distance(at) <= *radius)
}

/// Where `team`'s player powers can't land: around enemy structures with an exclusion range
/// (`RtsPlayerPowerExclusionData`, the command centres), unless `team` has Pierce Baffle.
pub fn exclusion_zones(
    data: &GameData,
    researched: &Researched,
    players: &Players,
    team: PlayerId,
    structures: &Query<(&Pose, &PlayerId, &Unit), With<Structure>>,
) -> Vec<(Vec2n, Num)> {
    if researched.has(team, PIERCE_BAFFLE) {
        return Vec::new();
    }
    structures
        .iter()
        .filter(|(_, t, _)| players.hostile(team, **t))
        .filter_map(|(tf, _, u)| Some((tf.pos.xz(), data.catalog.unit(&u.def)?.power_exclusion_range.map(n).filter(|r| *r > Num::ZERO)?)))
        .collect()
}

fn recharge(mut powers: ResMut<Powers>) {
    for p in powers.lists.iter_mut().flatten().filter(|p| !p.superweapon) {
        p.cooldown = p.cooldown.saturating_sub(1);
    }
}

/// `CNC_DEMO_POWER=<slot>[@ally]` (with optional `CNC_DEMO_ABILITY`): after a few seconds, the first
/// player fires that slot (any tier, ignoring rank) at the enemy army, or at its own army with
/// `@ally` (buffs). For unattended testing.
fn demo_power(
    tick: Res<SimTick>,
    mut powers: ResMut<Powers>,
    mut fired: Local<bool>,
    units: Query<(&super::SimId, &Pose, &PlayerId), With<Unit>>,
    players: Res<Players>,
    mut launch: MessageWriter<Launch>,
) {
    let Ok(spec) = std::env::var("CNC_DEMO_POWER") else {
        return;
    };
    if *fired || tick.secs() < Num::int(6) {
        return;
    }
    *fired = true;
    let (slot, ally) = match spec.split_once('@') {
        Some((s, side)) => (s.parse().unwrap_or(0), side == "ally"),
        None => (spec.parse().unwrap_or(0), false),
    };
    let side: Vec<Vec3n> = units
        .iter()
        .sort::<&super::SimId>()
        .filter(|(_, _, t)| if ally { players.allied(FIRST, **t) } else { players.hostile(FIRST, **t) })
        .map(|(_, tf, _)| tf.pos)
        .collect();
    if side.is_empty() || slot >= powers.lists[FIRST.index()].len() {
        return;
    }
    // Aim at the unit nearest the army's centre, so small-radius powers connect.
    let centre = side.iter().copied().sum::<Vec3n>() / Num::from_int(side.len() as i64);
    let at = side.iter().copied().min_by_key(|p| p.distance(centre)).unwrap_or(centre);
    let tier = std::env::var("CNC_DEMO_TIER").ok().and_then(|t| t.parse::<u32>().ok()).unwrap_or(1).max(1);
    let power = &mut powers.lists[FIRST.index()][slot];
    power.current = (tier - 1).min(power.tiers.len() as u32 - 1);
    info!("demo: firing {} at {:.0?}", power.tier().ebx, at.to_vec3());
    fire(&mut powers, FIRST, slot as u32, at, &mut launch);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn powers_cannot_land_near_an_enemy_command_centre() {
        // Command centres keep player powers 75 m away.
        let at = |x, z| Vec2n::new(Num::int(x), Num::int(z));
        let zones = [(at(100, 100), Num::int(75))];
        assert!(baffled(at(100, 170), &zones));
        assert!(!baffled(at(100, 180), &zones));
        assert!(!baffled(Vec2n::ZERO, &[]));
    }
}

//! Players and the relationships between them, as in Generals: every unit belongs to a player
//! (its [`PlayerId`] component); players on the same team are allies, players on different teams
//! enemies, and the neutral player (map objects) is neither.
//!
//! Per-player state (credits, power, fog, experience...) is kept in arrays of [`SLOTS`] indexed by
//! [`PlayerId::index`]. The match's players are set up once by the mode script (see `mode`).

use bevy::prelude::*;

use super::GameData;
use crate::blueprint::{Faction, GeneralDef};
use crate::num::{Num, Vec2n};

/// Most players a match can have, as Generals' multiplayer.
pub const MAX_PLAYERS: usize = 8;
/// Entries of a per-player array: every player plus the neutral one.
pub const SLOTS: usize = MAX_PLAYERS + 1;
/// Experience needed for each general rank (rank = thresholds passed + 1).
pub const RANKS: [i64; 5] = [3, 8, 15, 25, 40];

/// Experience points per side, from destroyed enemies.
#[derive(Resource, Default)]
pub struct Experience(pub [i64; SLOTS]);

/// General rank (from 1) reached with `xp` experience.
pub fn rank_of(xp: i64) -> u32 {
    RANKS.iter().filter(|&&r| xp >= r).count() as u32 + 1
}

/// Runs during `Startup` once the level is in place; systems that need the sides' factions and
/// generals (powers) or the opening forces run after it.
#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub struct MatchSetup;

/// The player an entity belongs to.
#[derive(Component, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug, serde::Serialize, serde::Deserialize)]
pub struct PlayerId(pub u8);

impl PlayerId {
    /// Owner of the map's own objects; at peace with everyone.
    pub const NEUTRAL: PlayerId = PlayerId(MAX_PLAYERS as u8);

    pub fn index(self) -> usize {
        self.0 as usize
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Relation {
    Ally,
    Neutral,
    Enemy,
}

/// The player (house) colours by colour slot: `Rts.HouseColor1..8` of the game's `Scripts/Game.cfg`
/// (in `initfs_Win32`), the fallback its front end would otherwise override.
pub const PALETTE: [[u8; 3]; MAX_PLAYERS] =
    [[95, 106, 214], [61, 144, 188], [93, 154, 74], [218, 211, 121], [238, 150, 17], [184, 44, 45], [211, 231, 229], [138, 97, 191]];
/// The order players are given colours when none is asked for: the palette's most distinct ones
/// first, so a 1v1 is blue against red.
const COLOR_ORDER: [usize; MAX_PLAYERS] = [0, 5, 2, 4, 3, 7, 1, 6];
/// `Rts.HouseColorNeutral`.
pub const NEUTRAL_COLOR: [u8; 3] = [128, 128, 128];

/// `Rts.MiniMapAllegianceColors` (on by default): the minimap shows the local player, its allies
/// and its enemies in `Rts.LocalPlayerColor`, `Rts.FriendColor` and `Rts.FoeColor`.
pub const LOCAL_COLOR: [u8; 3] = [0, 255, 0];
pub const FRIEND_COLOR: [u8; 3] = [255, 255, 0];
pub const FOE_COLOR: [u8; 3] = [255, 0, 0];

#[derive(Clone, Debug)]
pub struct Player {
    pub id: PlayerId,
    pub faction: Faction,
    /// Blueprint id of the general; `None` is the faction's classic general.
    pub general: Option<String>,
    /// Slot in [`PALETTE`].
    pub color: usize,
    /// The level start point (0-based) the player starts at.
    pub start: usize,
    /// Players with the same team are allies.
    pub team: u8,
}

/// The match's players, by id; the neutral player isn't listed.
#[derive(Resource, Clone, Debug)]
pub struct Players(Vec<Player>);

impl Default for Players {
    /// The 1v1 skirmish: EU against GLA.
    fn default() -> Self {
        let mut players = Players::new();
        players.add(Faction::Eu, None, 1, 0, None);
        players.add(Faction::Gla, None, 2, 1, None);
        players
    }
}

impl Players {
    pub fn new() -> Self {
        Players(Vec::new())
    }

    /// Adds a player and returns its id; `None` once the match is full.
    pub fn add(&mut self, faction: Faction, general: Option<String>, team: u8, start: usize, color: Option<usize>) -> Option<PlayerId> {
        if self.0.len() >= MAX_PLAYERS {
            return None;
        }
        let id = PlayerId(self.0.len() as u8);
        let color = color.unwrap_or_else(|| COLOR_ORDER.into_iter().find(|c| self.0.iter().all(|p| p.color != *c)).unwrap_or(0));
        self.0.push(Player { id, faction, general, color, start, team });
        Some(id)
    }

    pub fn get(&self, id: PlayerId) -> Option<&Player> {
        self.0.get(id.index())
    }

    pub fn iter(&self) -> impl Iterator<Item = &Player> {
        self.0.iter()
    }

    pub fn ids(&self) -> impl Iterator<Item = PlayerId> + '_ {
        self.0.iter().map(|p| p.id)
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// How `from` regards `to`. A player is its own ally; the neutral player, and players that
    /// aren't in the match, are neutral to everyone else.
    pub fn relation(&self, from: PlayerId, to: PlayerId) -> Relation {
        if from == to {
            return Relation::Ally;
        }
        match (self.get(from), self.get(to)) {
            (Some(a), Some(b)) if a.team == b.team => Relation::Ally,
            (Some(_), Some(_)) => Relation::Enemy,
            _ => Relation::Neutral,
        }
    }

    pub fn allied(&self, a: PlayerId, b: PlayerId) -> bool {
        self.relation(a, b) == Relation::Ally
    }

    pub fn hostile(&self, a: PlayerId, b: PlayerId) -> bool {
        self.relation(a, b) == Relation::Enemy
    }

    /// The other players of `id`'s team.
    pub fn allies_of(&self, id: PlayerId) -> impl Iterator<Item = PlayerId> + '_ {
        self.ids().filter(move |&p| p != id && self.allied(id, p))
    }

    pub fn enemies_of(&self, id: PlayerId) -> impl Iterator<Item = PlayerId> + '_ {
        self.ids().filter(move |&p| self.hostile(id, p))
    }

    /// The player whose vision `id` sees through: the first of its team. Allies share vision.
    pub fn vision_of(&self, id: PlayerId) -> PlayerId {
        self.ids().find(|&p| self.allied(id, p)).unwrap_or(id)
    }

    /// The start point a new player of `team` takes when none is asked for, among the level's
    /// `starts`: the free one nearest its first teammate's, else (the first of a team) the free one
    /// farthest from the players already placed. `None` when every start point is taken.
    pub fn pick_start(&self, starts: &[Vec2n], team: u8) -> Option<usize> {
        let free = (0..starts.len()).filter(|i| self.0.iter().all(|p| p.start != *i));
        let distance = |i: usize, j: usize| match (starts.get(i), starts.get(j)) {
            (Some(a), Some(b)) => a.distance(*b),
            _ => Num::ZERO,
        };
        if let Some(mate) = self.0.iter().find(|p| p.team == team) {
            return free.min_by_key(|&a| distance(a, mate.start));
        }
        let nearest_player = |i: usize| self.0.iter().map(|p| distance(i, p.start)).fold(Num::MAX, Num::min);
        // The first player takes the first start point; ties keep the lower index.
        free.rev().max_by_key(|&a| nearest_player(a))
    }

    /// Who a kill of `victim`'s unit counts for: the hostile player whose unit (`attacker`) made it,
    /// else the victim's only enemy, if it has just one.
    pub fn killer(&self, victim: PlayerId, attacker: Option<PlayerId>) -> Option<PlayerId> {
        match attacker {
            Some(a) if self.hostile(victim, a) => Some(a),
            Some(_) => None,
            None => {
                let mut enemies = self.enemies_of(victim);
                match (enemies.next(), enemies.next()) {
                    (Some(only), None) => Some(only),
                    _ => None,
                }
            }
        }
    }

    /// The teams in the match, in order of first appearance.
    pub fn teams(&self) -> Vec<u8> {
        let mut teams = Vec::new();
        for p in &self.0 {
            if !teams.contains(&p.team) {
                teams.push(p.team);
            }
        }
        teams
    }

    /// The level start point (0-based) of a player; the neutral player has none and gets 0.
    pub fn start(&self, id: PlayerId) -> usize {
        self.get(id).map_or(0, |p| p.start)
    }

    pub fn faction(&self, id: PlayerId) -> Faction {
        self.get(id).map_or(Faction::Any, |p| p.faction)
    }

    /// The player's general: the one set up, else its faction's classic general, else its first.
    pub fn general<'a>(&self, data: &'a GameData, id: PlayerId) -> Option<&'a GeneralDef> {
        let player = self.get(id)?;
        match &player.general {
            Some(general) => data.catalog.generals.iter().find(|g| &g.id == general),
            None => data.catalog.generals.iter().filter(|g| g.faction == Some(player.faction)).min_by_key(|g| !g.id.contains("classic")),
        }
    }

    /// The player's colour, sRGB.
    pub fn color(&self, id: PlayerId) -> [u8; 3] {
        self.get(id).map_or(NEUTRAL_COLOR, |p| PALETTE[p.color % MAX_PLAYERS])
    }

    /// The minimap colour of a player's units for the local player: its own, an ally's, an
    /// enemy's or the map's.
    pub fn allegiance_color(&self, local: PlayerId, id: PlayerId) -> [u8; 3] {
        match self.relation(local, id) {
            _ if id == local => LOCAL_COLOR,
            Relation::Ally => FRIEND_COLOR,
            Relation::Enemy => FOE_COLOR,
            Relation::Neutral => NEUTRAL_COLOR,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::num::n;

    /// Two teams of two and a lone third team: 0 and 2 on team 1, 1 and 3 on team 2, 4 alone.
    fn match_of_three_teams() -> Players {
        let mut players = Players::new();
        for (faction, team) in [(Faction::Eu, 1), (Faction::Gla, 2), (Faction::Apa, 1), (Faction::Eu, 2), (Faction::Gla, 3)] {
            players.add(faction, None, team, players.iter().count(), None).unwrap();
        }
        players
    }

    #[test]
    fn teammates_are_allies_and_other_teams_enemies() {
        let p = match_of_three_teams();
        assert_eq!(p.relation(PlayerId(0), PlayerId(2)), Relation::Ally);
        assert_eq!(p.relation(PlayerId(2), PlayerId(0)), Relation::Ally);
        assert_eq!(p.relation(PlayerId(0), PlayerId(0)), Relation::Ally);
        assert_eq!(p.relation(PlayerId(0), PlayerId(1)), Relation::Enemy);
        assert_eq!(p.relation(PlayerId(3), PlayerId(4)), Relation::Enemy);
        assert!(p.hostile(PlayerId(4), PlayerId(0)) && !p.allied(PlayerId(4), PlayerId(0)));
    }

    #[test]
    fn the_neutral_player_is_at_peace_with_everyone() {
        let p = match_of_three_teams();
        for id in p.ids() {
            assert_eq!(p.relation(id, PlayerId::NEUTRAL), Relation::Neutral);
            assert_eq!(p.relation(PlayerId::NEUTRAL, id), Relation::Neutral);
        }
        assert_eq!(p.relation(PlayerId::NEUTRAL, PlayerId::NEUTRAL), Relation::Ally);
    }

    #[test]
    fn allies_and_enemies_of_a_player() {
        let p = match_of_three_teams();
        assert_eq!(p.allies_of(PlayerId(0)).collect::<Vec<_>>(), [PlayerId(2)]);
        assert_eq!(p.enemies_of(PlayerId(0)).collect::<Vec<_>>(), [PlayerId(1), PlayerId(3), PlayerId(4)]);
        assert_eq!(p.allies_of(PlayerId(4)).count(), 0);
        assert_eq!(p.teams(), [1, 2, 3]);
    }

    #[test]
    fn a_kill_counts_for_the_enemy_that_made_it() {
        let p = match_of_three_teams();
        assert_eq!(p.killer(PlayerId(0), Some(PlayerId(4))), Some(PlayerId(4)));
        // Friendly fire and the neutral player's objects earn nothing.
        assert_eq!(p.killer(PlayerId(0), Some(PlayerId(2))), None);
        assert_eq!(p.killer(PlayerId(0), Some(PlayerId::NEUTRAL)), None);
        // Without a known attacker only a lone enemy can have made it.
        assert_eq!(p.killer(PlayerId(0), None), None);
        let duel = Players::default();
        assert_eq!(duel.killer(PlayerId(1), None), Some(PlayerId(0)));
    }

    #[test]
    fn allies_see_through_one_shared_vision() {
        let p = match_of_three_teams();
        assert_eq!(p.vision_of(PlayerId(0)), p.vision_of(PlayerId(2)));
        assert_eq!(p.vision_of(PlayerId(1)), p.vision_of(PlayerId(3)));
        assert_ne!(p.vision_of(PlayerId(0)), p.vision_of(PlayerId(1)));
        assert_ne!(p.vision_of(PlayerId(4)), p.vision_of(PlayerId(1)));
    }

    #[test]
    fn players_get_distinct_colours_unless_one_is_asked_for() {
        let mut p = Players::new();
        let a = p.add(Faction::Eu, None, 1, 0, None).unwrap();
        let b = p.add(Faction::Gla, None, 2, 1, Some(5)).unwrap();
        let c = p.add(Faction::Apa, None, 2, 2, None).unwrap();
        // Blue first; red is taken, so the next most distinct, green.
        assert_eq!([a, b, c].map(|id| p.color(id)), [PALETTE[0], PALETTE[5], PALETTE[2]]);
        assert_eq!(p.color(PlayerId::NEUTRAL), NEUTRAL_COLOR);
    }

    #[test]
    fn the_minimap_shows_allegiance() {
        let p = match_of_three_teams();
        assert_eq!(p.allegiance_color(PlayerId(0), PlayerId(0)), LOCAL_COLOR);
        assert_eq!(p.allegiance_color(PlayerId(0), PlayerId(2)), FRIEND_COLOR);
        assert_eq!(p.allegiance_color(PlayerId(0), PlayerId(4)), FOE_COLOR);
        assert_eq!(p.allegiance_color(PlayerId(0), PlayerId::NEUTRAL), NEUTRAL_COLOR);
        // Seen from another player, the same units change sides.
        assert_eq!(p.allegiance_color(PlayerId(1), PlayerId(0)), FOE_COLOR);
    }

    /// Monsoon's six start points (Bevy XZ): 1, 3 and 5 on one side of the map, 2, 4 and 6 on the
    /// other.
    fn monsoon() -> [Vec2n; 6] {
        [(313.1, -84.9), (-97.7, 380.2), (258.1, -217.1), (-253.3, 224.9), (97.5, -382.9), (-318.4, 79.7)].map(|(x, z)| Vec2n::new(n(x), n(z)))
    }

    fn place(lineup: &[u8], starts: &[Vec2n]) -> Vec<Option<usize>> {
        let mut p = Players::new();
        lineup
            .iter()
            .map(|&team| {
                let start = p.pick_start(starts, team);
                p.add(Faction::Eu, None, team, start.unwrap_or(99), None);
                start
            })
            .collect()
    }

    #[test]
    fn teammates_start_side_by_side_and_teams_apart() {
        // In either order of joining, each team holds one side of the map, every start point once.
        for lineup in [[1, 1, 1, 2, 2, 2], [1, 2, 1, 2, 1, 2]] {
            let starts = place(&lineup, &monsoon());
            assert_eq!(starts[0], Some(0), "the first player takes the first start point");
            let mut sides: Vec<(u8, usize)> = lineup.iter().zip(&starts).map(|(&team, s)| (team, s.unwrap() % 2)).collect();
            sides.sort();
            sides.dedup();
            assert_eq!(sides, [(1, 0), (2, 1)]);
            let mut taken: Vec<usize> = starts.iter().map(|s| s.unwrap()).collect();
            taken.sort();
            assert_eq!(taken, [0, 1, 2, 3, 4, 5]);
        }
    }

    #[test]
    fn a_duel_takes_both_start_points_and_a_full_level_none() {
        let kapukai = [Vec2n::new(n(276.3), n(-321.8)), Vec2n::new(n(-276.3), n(321.8))];
        assert_eq!(place(&[1, 2], &kapukai), [Some(0), Some(1)]);
        assert_eq!(place(&[1, 2, 3], &kapukai), [Some(0), Some(1), None]);
    }

    #[test]
    fn a_match_holds_at_most_eight_players() {
        let mut p = Players::new();
        for i in 0..MAX_PLAYERS {
            assert_eq!(p.add(Faction::Eu, None, i as u8, i, None), Some(PlayerId(i as u8)));
        }
        assert_eq!(p.add(Faction::Eu, None, 9, 9, None), None);
    }
}

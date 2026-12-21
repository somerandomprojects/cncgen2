//! Victory and defeat: per-side defeat detection, surrender and match statistics. The end-of-match
//! screens and the debug switches that end a match are the view's.
//!
//! The multiplayer levels carry no rules of their own (their objective lists are empty), so the
//! defeat rule is a player with no structures standing and no unit that could build one. Like
//! Generals' `VictoryConditions`, a defeated player's remaining forces are destroyed, a team is
//! out once all its players are, and the match is decided once at most one team is left; if the
//! last teams fall together nobody wins.

use bevy::prelude::*;

use super::Step;
use super::animation::Dying;
use super::construction::UnderConstruction;
use super::players::{PlayerId, Players, SLOTS};
use super::production::Credits;
use super::units::{Builder, Health, Structure, Unit};
use crate::num::Num;

/// A player gives up: it is defeated at once, whatever it still has standing.
#[derive(Message, Clone, Copy, Debug)]
pub struct Surrender(pub PlayerId);

/// The match has been decided. `winner` is the winning team, `None` when the last teams fell
/// together.
#[derive(Message, Clone, Copy, Debug)]
pub struct MatchOver {
    pub winner: Option<u8>,
}

/// What a side still has standing, as far as the defeat rule cares.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct Holdings {
    /// Structures, finished or under construction.
    pub structures: u32,
    /// Mobile units that can construct structures.
    pub builders: u32,
}

impl Holdings {
    /// No structure left and nothing that could build one.
    pub fn defeated(self) -> bool {
        self.structures == 0 && self.builders == 0
    }
}

/// The match is decided once at most one team has a player left undefeated; that team (if any)
/// wins.
pub fn decide(players: &Players, defeated: &[bool; SLOTS]) -> Option<Option<u8>> {
    let mut standing = players.teams().into_iter().filter(|&team| players.iter().any(|p| p.team == team && !defeated[p.id.index()]));
    match (standing.next(), standing.next()) {
        (Some(_), Some(_)) => None,
        (winner, _) => Some(winner),
    }
}

/// Per-side totals, after Generals' `ScoreKeeper`.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct SideStats {
    pub units_built: u32,
    pub units_lost: u32,
    pub units_destroyed: u32,
    pub structures_built: u32,
    pub structures_lost: u32,
    pub structures_destroyed: u32,
    pub credits_earned: i64,
    pub credits_spent: i64,
}

impl SideStats {
    /// Generals' `ScoreKeeper::calculateScore`: 100 per unit and structure built, 100 per enemy
    /// unit and structure destroyed, plus every credit earned.
    pub fn score(&self) -> i64 {
        100 * i64::from(self.units_built + self.structures_built + self.units_destroyed + self.structures_destroyed) + self.credits_earned
    }
}

/// The match's state: who has fallen, the result and the statistics.
#[derive(Resource, Default)]
pub struct Match {
    pub defeated: [bool; SLOTS],
    pub surrendered: [bool; SLOTS],
    pub stats: [SideStats; SLOTS],
    /// Winning team and the match time (s) when it was decided.
    pub result: Option<(Option<u8>, Num)>,
    /// Credits last tick, to split changes into earnings and spending.
    last_credits: Option<[i64; SLOTS]>,
}

pub fn plugin(app: &mut App) {
    app.init_resource::<Match>()
        .add_message::<Surrender>()
        .add_message::<MatchOver>()
        .add_systems(FixedUpdate, (count_built, count_losses, count_credits, judge).chain().in_set(Step::Late));
}

/// Units rolled out and structures finished after the opening forces were placed.
fn count_built(
    mut state: ResMut<Match>,
    mut started: Local<bool>,
    added: Query<(&PlayerId, Has<Structure>, Has<UnderConstruction>), Added<Unit>>,
    mut finished: RemovedComponents<UnderConstruction>,
    alive: Query<&PlayerId, (With<Structure>, Without<Dying>)>,
) {
    // The first run sees the opening forces, which nobody built.
    if !std::mem::replace(&mut *started, true) || state.result.is_some() {
        finished.clear();
        return;
    }
    for (team, structure, building) in &added {
        let stats = &mut state.stats[team.index()];
        match (structure, building) {
            (false, _) => stats.units_built += 1,
            (true, false) => stats.structures_built += 1,
            (true, true) => {}
        }
    }
    for e in finished.read() {
        if let Ok(team) = alive.get(e) {
            state.stats[team.index()].structures_built += 1;
        }
    }
}

/// Losses and kills from units starting to die; the kill counts for the player that made it.
fn count_losses(mut state: ResMut<Match>, players: Res<Players>, dying: Query<(&Dying, Has<Structure>), Added<Dying>>) {
    if state.result.is_some() {
        return;
    }
    for (dying, structure) in &dying {
        let lost = dying.team.index();
        let killer = players.killer(dying.team, dying.killer).map(PlayerId::index);
        let stats = &mut state.stats;
        if structure {
            stats[lost].structures_lost += 1;
            if let Some(k) = killer {
                stats[k].structures_destroyed += 1;
            }
        } else {
            stats[lost].units_lost += 1;
            if let Some(k) = killer {
                stats[k].units_destroyed += 1;
            }
        }
    }
}

/// Credit changes: rises are earnings, drops are spending.
fn count_credits(mut state: ResMut<Match>, credits: Res<Credits>) {
    let now = credits.0;
    let before = state.last_credits.replace(now);
    if state.result.is_some() {
        return;
    }
    let Some(before) = before else { return };
    for (i, (now, before)) in now.iter().zip(before).enumerate() {
        let delta = now - before;
        if delta > 0 {
            state.stats[i].credits_earned += delta;
        } else {
            state.stats[i].credits_spent -= delta;
        }
    }
}

/// Applies surrenders and the defeat rule, destroys the forces of newly defeated players and
/// announces the result once the match is decided.
fn judge(
    mut state: ResMut<Match>,
    players: Res<Players>,
    tick: Res<super::SimTick>,
    mut surrenders: MessageReader<Surrender>,
    mut forces: Query<(&PlayerId, &mut Health, Has<Structure>, Has<Builder>), (With<Unit>, Without<Dying>)>,
    mut over: MessageWriter<MatchOver>,
) {
    for Surrender(team) in surrenders.read() {
        state.surrendered[team.index()] = true;
    }
    let mut holdings = [Holdings::default(); SLOTS];
    for (team, health, structure, builder) in &forces {
        if health.hp <= Num::ZERO {
            continue;
        }
        let h = &mut holdings[team.index()];
        h.structures += u32::from(structure);
        h.builders += u32::from(builder);
    }
    let mut fallen = [false; SLOTS];
    for i in players.ids().map(PlayerId::index) {
        if !state.defeated[i] && (state.surrendered[i] || holdings[i].defeated()) {
            state.defeated[i] = true;
            fallen[i] = true;
            info!("player {i} has been defeated");
        }
    }
    if state.result.is_none()
        && let Some(winner) = decide(&players, &state.defeated)
    {
        state.result = Some((winner, tick.secs()));
        info!("match over after {:.0} s, winning team {winner:?}", tick.secs());
        over.write(MatchOver { winner });
    }
    if fallen.iter().any(|f| *f) {
        for (team, mut health, ..) in &mut forces {
            if fallen[team.index()] {
                health.hp = Num::ZERO;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::blueprint::Faction;

    fn app() -> App {
        let mut app = App::new();
        app.init_resource::<Match>()
            .init_resource::<Players>()
            .init_resource::<crate::SimTick>()
            .add_message::<Surrender>()
            .add_message::<MatchOver>()
            .add_systems(Update, (count_losses, judge).chain());
        app
    }

    #[derive(Clone, Copy)]
    enum Kind {
        Structure,
        Builder,
        Combat,
    }

    fn spawn(app: &mut App, team: PlayerId, kind: Kind) -> Entity {
        let unit = Unit {
            def: String::new(),
            speed: Num::ZERO,
            turn_rate: Num::ZERO,
            turret_speed: Num::ZERO,
            radius: Num::ONE,
            pick_radius: Num::ONE,
            height: Num::ONE,
        };
        let mut e = app.world_mut().spawn((team, unit, Health { hp: Num::int(100), max: Num::int(100) }));
        match kind {
            Kind::Structure => e.insert(Structure),
            Kind::Builder => e.insert(Builder),
            Kind::Combat => &mut e,
        };
        e.id()
    }

    fn hp(app: &App, e: Entity) -> Num {
        app.world().get::<Health>(e).unwrap().hp
    }

    fn announced(app: &mut App) -> Vec<Option<u8>> {
        app.world_mut().resource_mut::<Messages<MatchOver>>().drain().map(|m| m.winner).collect()
    }

    #[test]
    fn losing_the_last_structure_without_a_builder_loses_the_match() {
        let mut app = app();
        spawn(&mut app, PlayerId(0), Kind::Structure);
        let base = spawn(&mut app, PlayerId(1), Kind::Structure);
        let tank = spawn(&mut app, PlayerId(1), Kind::Combat);
        app.update();
        assert_eq!(announced(&mut app), vec![]);

        app.world_mut().get_mut::<Health>(base).unwrap().hp = Num::ZERO;
        app.update();
        assert_eq!(announced(&mut app), vec![Some(1)]);
        assert_eq!(app.world().resource::<Match>().defeated[..2], [false, true]);
        // Like Generals' killPlayer, the fallen side's remaining forces are destroyed.
        assert_eq!(hp(&app, tank), Num::ZERO);
    }

    #[test]
    fn a_builder_keeps_a_side_without_structures_in_the_match() {
        let mut app = app();
        spawn(&mut app, PlayerId(0), Kind::Structure);
        spawn(&mut app, PlayerId(1), Kind::Builder);
        spawn(&mut app, PlayerId(1), Kind::Combat);
        app.update();
        assert_eq!(announced(&mut app), vec![]);
        assert_eq!(app.world().resource::<Match>().defeated[..2], [false, false]);
    }

    #[test]
    fn combat_units_alone_do_not_keep_a_side_in_the_match() {
        let mut app = app();
        spawn(&mut app, PlayerId(0), Kind::Structure);
        spawn(&mut app, PlayerId(1), Kind::Combat);
        app.update();
        assert_eq!(announced(&mut app), vec![Some(1)]);
    }

    #[test]
    fn surrender_loses_with_the_base_standing() {
        let mut app = app();
        let base = spawn(&mut app, PlayerId(0), Kind::Structure);
        spawn(&mut app, PlayerId(1), Kind::Structure);
        app.update();
        app.world_mut().write_message(Surrender(PlayerId(0)));
        app.update();
        assert_eq!(announced(&mut app), vec![Some(2)]);
        assert_eq!(hp(&app, base), Num::ZERO);
    }

    #[test]
    fn the_result_is_announced_once() {
        let mut app = app();
        spawn(&mut app, PlayerId(0), Kind::Structure);
        app.update();
        app.update();
        assert_eq!(announced(&mut app), vec![Some(1)]);
        assert_eq!(app.world().resource::<Match>().result.map(|r| r.0), Some(Some(1)));
    }

    #[test]
    fn sides_falling_together_is_a_draw() {
        let mut app = app();
        app.update();
        assert_eq!(announced(&mut app), vec![None]);
    }

    #[test]
    fn losses_count_for_the_side_and_as_kills_for_its_enemy() {
        let mut app = app();
        spawn(&mut app, PlayerId(0), Kind::Structure);
        spawn(&mut app, PlayerId(1), Kind::Structure);
        app.world_mut().spawn((Dying { until: 20, team: PlayerId(1), killer: None }, Structure));
        app.world_mut().spawn(Dying { until: 20, team: PlayerId(1), killer: None });
        app.world_mut().spawn(Dying { until: 20, team: PlayerId(0), killer: None });
        app.update();
        let stats = app.world().resource::<Match>().stats;
        assert_eq!((stats[1].structures_lost, stats[1].units_lost, stats[1].units_destroyed), (1, 1, 1));
        assert_eq!((stats[0].structures_destroyed, stats[0].units_destroyed, stats[0].units_lost), (1, 1, 1));
    }

    /// Players 0 and 2 against 1 and 3.
    fn two_against_two(app: &mut App) {
        let mut players = Players::new();
        for (faction, team) in [(Faction::Eu, 1), (Faction::Gla, 2), (Faction::Apa, 1), (Faction::Eu, 2)] {
            players.add(faction, None, team, players.iter().count(), None);
        }
        app.insert_resource(players);
    }

    #[test]
    fn a_team_stays_in_the_match_while_one_of_its_players_does() {
        let mut app = app();
        two_against_two(&mut app);
        let fallen = spawn(&mut app, PlayerId(0), Kind::Structure);
        let tank = spawn(&mut app, PlayerId(0), Kind::Combat);
        let ally = spawn(&mut app, PlayerId(2), Kind::Structure);
        spawn(&mut app, PlayerId(1), Kind::Structure);
        spawn(&mut app, PlayerId(3), Kind::Structure);
        app.update();
        app.world_mut().get_mut::<Health>(fallen).unwrap().hp = Num::ZERO;
        app.update();
        assert_eq!(announced(&mut app), vec![]);
        assert_eq!(app.world().resource::<Match>().defeated[..4], [true, false, false, false]);
        // The defeated player's forces go, its ally's stay.
        assert_eq!(hp(&app, tank), Num::ZERO);
        assert_eq!(hp(&app, ally), Num::int(100));

        app.world_mut().get_mut::<Health>(ally).unwrap().hp = Num::ZERO;
        app.update();
        assert_eq!(announced(&mut app), vec![Some(2)]);
    }

    #[test]
    fn a_surrender_defeats_only_the_player_that_gives_up() {
        let mut app = app();
        two_against_two(&mut app);
        for id in 0..4 {
            spawn(&mut app, PlayerId(id), Kind::Structure);
        }
        app.update();
        app.world_mut().write_message(Surrender(PlayerId(1)));
        app.update();
        assert_eq!(announced(&mut app), vec![]);
        assert_eq!(app.world().resource::<Match>().defeated[..4], [false, true, false, false]);
    }

    #[test]
    fn a_kill_counts_for_the_player_whose_unit_made_it() {
        let mut app = app();
        two_against_two(&mut app);
        app.world_mut().spawn(Dying { until: 20, team: PlayerId(1), killer: Some(PlayerId(2)) });
        // With two enemies and no known attacker, nobody is credited.
        app.world_mut().spawn(Dying { until: 20, team: PlayerId(3), killer: None });
        app.update();
        let stats = app.world().resource::<Match>().stats;
        assert_eq!(stats.map(|s| s.units_destroyed)[..4], [0, 0, 1, 0]);
        assert_eq!(stats.map(|s| s.units_lost)[..4], [0, 1, 0, 1]);
    }

    #[test]
    fn score_follows_generals_score_keeper() {
        // 5 units + 2 structures built, 7 units + 1 structure destroyed: 15 x 100, plus 1,250 earned.
        let stats = SideStats {
            units_built: 5,
            structures_built: 2,
            units_destroyed: 7,
            structures_destroyed: 1,
            units_lost: 9,
            structures_lost: 4,
            credits_earned: 1250,
            credits_spent: 3000,
        };
        assert_eq!(stats.score(), 2750);
    }
}

//! The simulation: game state and the rules that change it, from the game's own data. It advances
//! in fixed ticks (see [`TICK_HZ`]) on [`command`]s alone; it draws nothing and knows no local
//! player: the view shows it, and turns a player's input into commands.

pub use cnc_assets::{anim, fbassets, heightfield, layout, loc, vegetation};
pub use cnc_fb::{blueprint, cache, dbo, ebx, fb, fbformat, materials, player_ability, space, weapon_visuals};

pub mod air;
pub mod ammo;
pub mod animation;
pub mod checksum;
pub mod combat;
pub mod command;
pub mod construction;
pub mod deploy;
pub mod economy;
pub mod effects;
pub mod fog;
pub mod garrison;
pub mod ground;
pub mod locomotor;
pub mod lookup;
pub mod models;
pub mod movement;
pub mod nav;
pub mod num;
pub mod orders;
pub mod outcome;
pub mod placement;
pub mod players;
pub mod pose;
pub mod power;
pub mod powers;
pub mod production;
pub mod props;
pub mod repair;
pub mod sound;
pub mod status;
pub mod trees;
pub mod tunnels;
pub mod units;
pub mod upgrades;
pub mod veterancy;
pub mod weapon_fx;

#[cfg(feature = "load")]
use std::path::Path;

use std::time::Duration;

use bevy::prelude::*;

use crate::blueprint::UnitCatalog;
#[cfg(feature = "load")]
use crate::cache::cached;
use crate::fb::Archive;
#[cfg(feature = "load")]
use crate::fb::ArchiveIndex;
use crate::fbassets::MaterialDb;
use crate::heightfield::Heightfield;
use crate::layout::{Landmark, Placement};
use crate::loc::Strings;
use crate::nav::NavGrid;

pub use command::{CommandKind, CommandQueue, Issuer, OrderCommand, SimCommand, SimId, SimIds};
pub use units::{Health, PlayerId, Structure, Unit};

/// Camera and unit bounds around the map centre (KapuKai's playable area is about ±350 m).
pub const MAP_HALF: num::Num = num::Num::int(450);

/// What the rules read of the game data, loaded before the app starts.
#[derive(Resource)]
pub struct GameData {
    pub archive: Archive,
    pub materials: MaterialDb,
    pub catalog: UnitCatalog,
    pub level: SimLevel,
    pub strings: Strings,
}

/// What the rules read of a level: its ground, what it places (breakable props and trees among
/// them), its gameplay landmarks and its start points.
/// The heights are converted to fixed point once, at load (or on first use where a test builds a
/// level by hand).
#[derive(Default)]
pub struct SimLevel {
    pub heightfield: Heightfield,
    pub placements: Vec<Placement>,
    pub landmarks: Vec<Landmark>,
    /// Start points, Bevy space, by index.
    pub start_positions: Vec<num::Vec3n>,
    /// Horizontal direction each start camera looks in, Bevy space, indexed like `start_positions`.
    pub start_views: Vec<num::Vec3n>,
    /// The heightfield in fixed point, converted on first use.
    pub ground: std::sync::OnceLock<ground::SimGround>,
}

impl SimLevel {
    /// Start point `index`, if the level has one.
    pub fn start_position(&self, index: usize) -> Option<num::Vec3n> {
        self.start_positions.get(index).copied()
    }

    /// Start positions and landmarks bound the area players fight over; the terrain extends far
    /// beyond it as scenery. `margin` around them, clamped to the terrain: the corners (min, max),
    /// Bevy XZ.
    pub fn playable_bounds(&self, margin: num::Num) -> (num::Vec2n, num::Vec2n) {
        playable_rect(&self.heightfield, &self.start_positions, &self.landmarks, margin)
    }
}

/// [`SimLevel::playable_bounds`] of a level's parts (the nav grid's area too).
pub(crate) fn playable_rect(
    heightfield: &Heightfield,
    start_positions: &[num::Vec3n],
    landmarks: &[Landmark],
    margin: num::Num,
) -> (num::Vec2n, num::Vec2n) {
    use bevy::math::Vec3Swizzles;
    let points = start_positions.iter().map(|p| p.xz().to_vec2()).chain(landmarks.iter().map(|l| l.position.xz()));
    let rect = heightfield.bounds_around(points, margin.to_f32());
    (num::Vec2n::from_vec2(rect.min), num::Vec2n::from_vec2(rect.max))
}

impl GameData {
    /// The rules' data for `level` from the game's `Data` directory, the level's navigation grid,
    /// and the whole level (for drawing). Decoded data comes from the on-disk cache where one is
    /// set (`cache::set_global`).
    #[cfg(feature = "load")]
    pub fn load(data_dir: &Path, level_name: &str) -> anyhow::Result<(GameData, Nav, cnc_assets::level::LevelScene)> {
        let cache = crate::cache::global();
        let index = cached(cache, "archive", || ArchiveIndex::build(data_dir))
            .map_err(|e| e.context(format!("opening game data at {}", data_dir.display())))?;
        let archive = Archive::with_index(data_dir, index);
        let materials = cached(cache, "materials", || MaterialDb::build(&archive)).map_err(|e| e.context("building material database"))?;
        let mut catalog = cached(cache, "catalog", || UnitCatalog::load(&archive)).map_err(|e| e.context("loading unit catalog"))?;
        let mut level = cached(cache, &format!("level/{level_name}"), || cnc_assets::level::load_level(&archive, level_name))
            .map_err(|e| e.context(format!("loading level {level_name}")))?;
        // The level's placed blueprints (breakable props, oil wells) join the catalog.
        let mut placed: Vec<String> =
            level.placements.iter().filter_map(|p| p.blueprint.clone()).chain(level.landmarks.iter().map(|l| l.blueprint.clone())).collect();
        placed.sort();
        placed.dedup();
        placed.retain(|id| catalog.unit(id).is_none());
        let props = cached(cache, &format!("props/{level_name}"), || UnitCatalog::load_blueprints(&archive, &placed))
            .map_err(|e| e.context("loading level blueprints"))?;
        catalog.units.extend(props);
        // Breakable props are runtime obstacles (`props`), so they can be cleared when they break.
        let placements = std::mem::take(&mut level.placements);
        level.placements = placements.iter().filter(|p| !p.blueprint.as_deref().is_some_and(|b| props::is_breakable(&catalog, b))).cloned().collect();
        let nav = NavGrid::build(&archive, &level).map_err(|e| e.context("building navigation grid"))?;
        level.placements = placements;
        let strings = Strings::load(&archive, "en").map_err(|e| e.context("loading strings"))?;
        let rules_level = SimLevel {
            heightfield: level.heightfield.clone(),
            placements: level.placements.clone(),
            landmarks: level.landmarks.clone(),
            start_positions: level.start_positions.iter().map(|p| num::Vec3n::from_vec3(*p)).collect(),
            start_views: level.start_views.iter().map(|v| num::Vec3n::from_vec3(*v)).collect(),
            ground: ground::SimGround::new(&level.heightfield).into(),
        };
        Ok((GameData { archive, materials, catalog, level: rules_level, strings }, Nav(nav), level))
    }

    pub fn terrain(&self) -> &Heightfield {
        &self.level.heightfield
    }

    /// The point on the ground under `p` (Bevy XZ).
    pub fn ground_n(&self, p: num::Vec2n) -> num::Vec3n {
        let ground = self.level.ground.get_or_init(|| ground::SimGround::new(&self.level.heightfield));
        p.extend_xz(ground.height_at(p))
    }
}

/// Passability for ground units; structures are added as obstacles when spawned.
#[derive(Resource)]
pub struct Nav(pub NavGrid);

impl Nav {
    /// The grid's cell size, m.
    pub fn cell(&self) -> num::Num {
        self.0.cell
    }

    /// Whether a unit of `radius` fits at `p`.
    pub fn passable(&self, p: num::Vec2n, radius: num::Num) -> bool {
        self.0.passable_at(p, radius)
    }
}

/// Simulation ticks per second: the game's `GameTimeSettings.MaxSimFps` (`default/settings_win32`),
/// 30, which is also Generals' `LOGICFRAMES_PER_SECOND`, so a tick is one of Generals' logic
/// frames and its per-frame rules apply per tick unchanged. Every game rule advances in whole
/// ticks of [`DT`] in `FixedUpdate`, where `Res<Time>` is the fixed clock; nothing in the
/// simulation reads the frame's time.
pub const TICK_HZ: u32 = 30;
/// Generals' `LOGICFRAMES_PER_SECOND`. The rules ported from it count frames and fractions per
/// frame; they hold only while a tick is a frame.
pub const GENERALS_FRAMES_PER_SECOND: u32 = 30;
const _: () = assert!(TICK_HZ == GENERALS_FRAMES_PER_SECOND, "Generals' per-frame rules need a tick to be one of its logic frames");
/// A tick on Bevy's clocks: 33 333 333 ns, as `Time::<Fixed>::from_hz(30.0)` has it.
pub const TICK: Duration = Duration::from_nanos(1_000_000_000 / TICK_HZ as u64);
/// Seconds of game time per tick.
pub const DT: num::Num = num::Num::ratio(1, TICK_HZ as i64);

/// Ticks in `secs` seconds of game time, rounded up: a timer of `secs` runs out on this tick.
pub fn ticks(secs: num::Num) -> u64 {
    // A product a hair over a whole number (the data's 0.1 s is 0.1000000015 s) is that number.
    (secs.max(num::Num::ZERO) * num::Num::int(TICK_HZ as i32) - num::Num::ratio(1, 1000)).ceil_int().max(0) as u64
}

/// Ticks simulated so far; tick `n` runs with `SimTick(n)`, the first being 1.
#[derive(Resource, Default, Debug, Clone, Copy, PartialEq, Eq)]
pub struct SimTick(pub u64);

impl SimTick {
    /// Game seconds at the end of this tick.
    pub fn secs(self) -> num::Num {
        num::Num::from_int(self.0 as i64) / num::Num::int(TICK_HZ as i32)
    }
}

/// The simulation's random numbers: one xorshift stream, seeded per match, drawn in a fixed order.
#[derive(Resource, Clone, Debug, PartialEq, Eq, Hash)]
pub struct SimRng(u64);

impl SimRng {
    pub fn seeded(seed: u64) -> Self {
        SimRng(seed.max(1))
    }

    fn next(&mut self) -> u64 {
        let s = &mut self.0;
        *s ^= *s >> 12;
        *s ^= *s << 25;
        *s ^= *s >> 27;
        s.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    /// Uniform in [0, 1): 24 random bits, exact in either representation of `Num`.
    pub fn uniform_n(&mut self) -> num::Num {
        num::Num::ratio((self.next() >> 40) as i64, 1 << 24)
    }
}

impl Default for SimRng {
    fn default() -> Self {
        SimRng::seeded(0x9E37_79B9_7F4A_7C15)
    }
}

/// Ordering of a simulation tick in `FixedUpdate`.
#[derive(SystemSet, Debug, Clone, PartialEq, Eq, Hash)]
pub enum Step {
    /// The tick's commands are applied (see [`command`]).
    Commands,
    /// Orders arrive and are handed to the systems that act on them.
    Input,
    Movement,
    Combat,
    /// Bookkeeping on the tick's outcome: statistics, the match result, veterancy, props.
    Late,
}

/// The whole simulation: its clock, its rules and their state.
pub fn plugin(app: &mut App) {
    clock(app);
    app.add_plugins((units::plugin, movement::plugin, combat::plugin, sound::plugin, production::plugin, construction::plugin, powers::plugin))
        .add_plugins((animation::plugin, fog::plugin, status::plugin, effects::plugin, outcome::plugin, economy::plugin, power::plugin))
        .add_plugins((weapon_fx::plugin, upgrades::plugin, veterancy::plugin, tunnels::plugin, props::plugin, trees::plugin, deploy::plugin))
        .add_plugins((orders::plugin, air::plugin, garrison::plugin, repair::plugin));
}

/// The tick clock and the order of a tick.
fn clock(app: &mut App) {
    app.insert_resource(Time::<Fixed>::from_duration(TICK))
        .init_resource::<SimTick>()
        .init_resource::<SimRng>()
        .configure_sets(FixedUpdate, (Step::Commands, Step::Input, Step::Movement, Step::Combat, Step::Late).chain())
        .add_systems(FixedFirst, |mut tick: ResMut<SimTick>| tick.0 += 1)
        .add_plugins(command::plugin);
    if std::env::var_os("CNC_DIAG").is_some() {
        app.init_resource::<TickCost>()
            .add_systems(FixedFirst, |mut cost: ResMut<TickCost>| cost.started = Some(std::time::Instant::now()))
            .add_systems(FixedLast, TickCost::record)
            .add_systems(Last, TickCost::report);
    }
}

/// `CNC_DIAG`: wall time of the simulation's ticks (`FixedFirst` to `FixedLast`), logged each
/// second of wall time. A diagnostic only; it changes no game state.
#[derive(Resource, Default)]
struct TickCost {
    started: Option<std::time::Instant>,
    ticks: u32,
    total: Duration,
    worst: Duration,
    since: Option<std::time::Instant>,
}

impl TickCost {
    fn record(mut cost: ResMut<TickCost>) {
        let Some(started) = cost.started.take() else { return };
        let took = started.elapsed();
        cost.ticks += 1;
        cost.total += took;
        cost.worst = cost.worst.max(took);
    }

    fn report(mut cost: ResMut<TickCost>, tick: Res<SimTick>) {
        let now = std::time::Instant::now();
        if cost.since.is_some_and(|t| now - t < Duration::from_secs(1)) {
            return;
        }
        cost.since = Some(now);
        if cost.ticks > 0 {
            info!("sim: tick {} | {} ticks, avg {} ms, worst {} ms", tick.0, cost.ticks, Millis(cost.total / cost.ticks), Millis(cost.worst));
        }
        *cost = TickCost { since: cost.since, ..default() };
    }
}

/// A wall-clock duration shown in milliseconds to the microsecond, for diagnostics.
pub(crate) struct Millis(pub Duration);

impl std::fmt::Display for Millis {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let us = self.0.as_micros();
        write!(f, "{}.{:03}", us / 1000, us % 1000)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::num::{Num, n};

    #[test]
    fn a_timer_runs_out_on_the_tick_that_ends_it() {
        assert_eq!(ticks(Num::ONE), 30);
        assert_eq!(ticks(Num::ratio(7, 30)), 7);
        // The data's 0.1 s is a hair over a tenth: still three ticks.
        assert_eq!(ticks(n(0.1)), 3);
        assert_eq!(ticks(n(0.35)), 11, "10.5 ticks run out on the 11th");
        assert_eq!((ticks(Num::ZERO), ticks(-Num::ONE)), (0, 0));
        assert_eq!(SimTick(45).secs(), Num::ratio(3, 2));
    }

    #[test]
    fn random_draws_spread_over_the_unit_interval() {
        let mut rng = SimRng::default();
        let draws: Vec<Num> = (0..4000).map(|_| rng.uniform_n()).collect();
        assert!(draws.iter().all(|x| (Num::ZERO..Num::ONE).contains(x)));
        // Each tenth of the interval gets about a tenth of the draws.
        for tenth in 0..10 {
            let (lo, hi) = (Num::ratio(tenth, 10), Num::ratio(tenth + 1, 10));
            let count = draws.iter().filter(|x| (lo..hi).contains(*x)).count();
            assert!((300..500).contains(&count), "{count} draws in [{lo}, {hi})");
        }
    }
}

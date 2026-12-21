//! The simulation on the game's own data (KapuKai, EU against GLA), without drawing: a match of
//! supply centers, harvesters working the level's resource nodes and two armies meeting in the
//! middle plays out identically from the same commands, however its frames are paced; and a unit
//! moves, and a build finishes, at the rates in its blueprint.

use std::path::{Path, PathBuf};
use std::time::Duration;

use bevy::prelude::*;
use bevy::time::TimeUpdateStrategy;
use cnc_sim::blueprint::{Faction, UnitDef, UnitKind};
use cnc_sim::checksum::state_hash;
use cnc_sim::num::{Num, Vec2n, Vec3n};
use cnc_sim::players::{PlayerId, Players};
use cnc_sim::pose::Pose;
use cnc_sim::units::{auto_fires, start_position};
use cnc_sim::{CommandKind, CommandQueue, DT, GameData, OrderCommand, SimCommand, SimId, SimTick, TICK_HZ, Unit};

const LEVEL: &str = "levels/mp/pvp/dm_kapukai_1v1_jks/dm_kapukai_1v1_jks";

fn data_dir() -> Option<PathBuf> {
    match std::env::var_os("CNC_DATA") {
        Some(dir) => Some(PathBuf::from(dir)),
        None => {
            assert!(std::env::var_os("CNC_REQUIRE_DATA").is_none(), "CNC_REQUIRE_DATA is set but CNC_DATA is not");
            eprintln!("skipped: CNC_DATA not set");
            None
        }
    }
}

/// The simulation on KapuKai with the default lineup, driven by frames of `pace`.
fn app(dir: &Path, pace: Duration) -> App {
    cnc_sim::cache::set_global(cnc_sim::cache::Cache::open(dir));
    let (data, nav, _) = GameData::load(dir, LEVEL).expect("loading the level");
    let mut app = App::new();
    app.add_plugins(MinimalPlugins)
        .insert_resource(data)
        .insert_resource(nav)
        .insert_resource(Players::default())
        .insert_resource(TimeUpdateStrategy::ManualDuration(pace))
        .add_plugins(cnc_sim::plugin);
    app
}

/// A faction's supply center, the harvester it builds and its two cheapest armed vehicles.
fn forces(data: &GameData, faction: Faction) -> (String, String, Vec<String>) {
    let ours = |d: &&UnitDef| d.faction == Some(faction);
    let depot = data
        .catalog
        .units
        .values()
        .filter(ours)
        .filter(|d| d.kind == UnitKind::Structure && d.collector.is_some())
        .min_by_key(|d| (d.cost.gold, d.id.clone()))
        .expect("a supply center");
    let harvester = data
        .catalog
        .build_options(None, &depot.id)
        .into_iter()
        .filter(|o| o.unlocked)
        .filter_map(|o| data.catalog.unit(&o.unit))
        .find(|d| d.harvester.is_some())
        .expect("a harvester the supply center builds");
    let mut armed: Vec<&UnitDef> = data
        .catalog
        .units
        .values()
        .filter(ours)
        .filter(|d| d.kind == UnitKind::Vehicle && d.harvester.is_none() && d.production.is_none() && d.movement.is_some())
        .filter(|d| d.weapons.iter().any(|w| w.enabled && auto_fires(w)) && d.cost.gold > 0)
        .collect();
    armed.sort_by_key(|d| (d.cost.gold, d.id.clone()));
    (depot.id.clone(), harvester.id.clone(), armed.iter().take(2).map(|d| d.id.clone()).collect())
}

fn spawn(player: PlayerId, name: &str, at: Vec3, yaw: f32) -> SimCommand {
    let pose = Pose::from_transform(&Transform::from_translation(at).with_rotation(Quat::from_rotation_y(yaw)));
    SimCommand::host(CommandKind::Spawn { player, name: name.into(), pose, clear: true, tag: 0 })
}

/// The simulation's id of each live unit of `player`'s with blueprint `def`, in spawn order.
fn ids_of(world: &mut World, player: PlayerId, defs: &[String]) -> Vec<SimId> {
    let mut ids: Vec<SimId> = world
        .query::<(&SimId, &Unit, &PlayerId)>()
        .iter(world)
        .filter(|(_, u, p)| **p == player && defs.contains(&u.def))
        .map(|(id, ..)| *id)
        .collect();
    ids.sort();
    ids
}

/// Runs whole ticks until tick `n` has run.
fn run_to(app: &mut App, n: u64) {
    while app.world().resource::<SimTick>().0 < n {
        app.update();
    }
}

/// Each side's supply center at its start, two harvesters and six vehicles, one a tick; then, on
/// tick 40, the armies move on the map's centre.
fn script(app: &mut App) {
    let data = app.world().resource::<GameData>();
    let players = app.world().resource::<Players>().clone();
    let mut commands = Vec::new();
    let mut armed_of = Vec::new();
    for player in players.ids() {
        let (depot, harvester, armed) = forces(data, players.faction(player));
        let start = data.ground_n(start_position(data, players.start(player)).xz()).to_vec3();
        let toward = (-start).with_y(0.0).normalize_or(Vec3::Z);
        let yaw = f32::atan2(-toward.x, -toward.z);
        let side = toward.cross(Vec3::Y);
        commands.push((1, spawn(player, &depot, start, yaw)));
        for i in 0..2 {
            commands.push((2, spawn(player, &harvester, start - toward * 25.0 + side * (i as f32 * 10.0 - 5.0), yaw)));
        }
        for i in 0..6 {
            let at = start + toward * 40.0 + side * ((i % 3) as f32 * 12.0 - 12.0) + toward * (i / 3) as f32 * 12.0;
            commands.push((3 + i as u64, spawn(player, &armed[i % armed.len()], at, yaw)));
        }
        armed_of.push((player, armed));
    }
    let centre = data.ground_n(Vec2n::ZERO).to_vec3();
    let mut queue = app.world_mut().resource_mut::<CommandQueue>();
    for (tick, command) in commands {
        queue.schedule(tick, command);
    }
    run_to(app, 20);
    for (player, armed) in armed_of {
        let army = ids_of(app.world_mut(), player, &armed);
        assert_eq!(army.len(), 6, "{player:?}'s army");
        let mut queue = app.world_mut().resource_mut::<CommandQueue>();
        for &unit in &army {
            queue.schedule(40, SimCommand::player(player, CommandKind::Order { unit, order: OrderCommand::Move(Vec3n::from_vec3(centre)) }));
        }
        queue.schedule(40, SimCommand::player(player, CommandKind::GroupMove { units: army, target: Vec3n::from_vec3(centre) }));
    }
}

/// The state's hash every 20 ticks, and the sides' credits on the last tick.
#[derive(Resource, Default)]
struct Hashes(Vec<(u64, u64)>, [i64; 2]);

fn record(world: &mut World) {
    let tick = world.resource::<SimTick>().0;
    if tick.is_multiple_of(20) {
        let hash = state_hash(world);
        world.resource_mut::<Hashes>().0.push((tick, hash));
    }
    if tick == TICKS {
        let credits = world.resource::<cnc_sim::production::Credits>().0;
        world.resource_mut::<Hashes>().1 = [credits[0], credits[1]];
    }
}

/// Moves the simulation's entities between archetypes and allocates entities in between ticks, as
/// a view does.
#[derive(Component)]
struct Drawn;

fn churn(mut commands: Commands, mut frame: Local<u64>, sim: Query<(Entity, &SimId)>) {
    *frame += 1;
    for (e, id) in &sim {
        if (id.0 + *frame).is_multiple_of(3) {
            commands.entity(e).insert(Drawn);
        } else {
            commands.entity(e).remove::<Drawn>();
        }
    }
    let junk = commands.spawn(Drawn).id();
    if frame.is_multiple_of(2) {
        commands.entity(junk).despawn();
    }
}

/// 45 game seconds.
const TICKS: u64 = 45 * TICK_HZ as u64;

/// Frames of exactly one tick, as `Time<Fixed>::from_hz` steps.
fn one_tick() -> Duration {
    Duration::from_secs_f64(1.0 / TICK_HZ as f64)
}

/// The hashes, and the sides' credits at the end.
fn run(dir: &Path, pace: Duration, view: bool) -> (Vec<(u64, u64)>, [i64; 2]) {
    let mut app = app(dir, pace);
    app.init_resource::<Hashes>().add_systems(FixedLast, record);
    if view {
        app.add_systems(Update, churn);
    }
    script(&mut app);
    run_to(&mut app, TICKS);
    let hashes = std::mem::take(&mut *app.world_mut().resource_mut::<Hashes>());
    (hashes.0.into_iter().filter(|(t, _)| *t <= TICKS).collect(), hashes.1)
}

#[test]
fn a_match_replays_identically_whatever_the_frame_pacing() {
    let Some(dir) = data_dir() else { return };
    let one_tick = one_tick();
    let first = run(&dir, one_tick, false);
    assert_eq!(first.0.len(), (TICKS / 20) as usize);
    // The harvesters brought money in.
    assert!(first.1.iter().all(|c| *c > 0), "credits {:?}", first.1);
    assert_eq!(run(&dir, one_tick, false), first, "a second run of the same commands");
    assert_eq!(run(&dir, Duration::from_millis(130), true), first, "several ticks a frame, with a view churning entities");
    same_as_the_other_profile(&first.0);
}

/// Debug and release builds of the same source play the same match: each run leaves its hashes
/// in the target directory under its profile, keyed by a fingerprint of the source, and checks
/// them against the other profile's, when that has run on the same source.
fn same_as_the_other_profile(hashes: &[(u64, u64)]) {
    use std::hash::Hasher;
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut fingerprint = cnc_sim::checksum::StableHasher::default();
    let mut files: Vec<PathBuf> = ["crates/cnc_sim/src", "crates/cnc_assets/src", "crates/cnc_fb/src", "tests/all/data"]
        .iter()
        .flat_map(|d| walk(&root.join(d)))
        .chain([root.join("Cargo.lock")])
        .collect();
    files.sort();
    for f in &files {
        fingerprint.write(&std::fs::read(f).unwrap_or_default());
    }
    let (mine, theirs) = if cfg!(debug_assertions) { ("debug", "release") } else { ("release", "debug") };
    let file = |profile: &str| Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("sim-hashes-{profile}-{:016x}.txt", fingerprint.finish()));
    let text: String = hashes.iter().map(|(t, h)| format!("{t} {h:016x}\n")).collect();
    std::fs::write(file(mine), &text).expect("writing this profile's hashes");
    match std::fs::read_to_string(file(theirs)) {
        Ok(other) => assert_eq!(other, text, "{mine} and {theirs} builds played different matches"),
        Err(_) => eprintln!("no {theirs} run on this source yet; its run will compare"),
    }
}

fn walk(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else { return Vec::new() };
    entries.flatten().flat_map(|e| if e.path().is_dir() { walk(&e.path()) } else { vec![e.path()] }).collect()
}

fn until(app: &mut App, limit: u64, mut done: impl FnMut(&mut World) -> bool) -> Option<u64> {
    while app.world().resource::<SimTick>().0 < limit {
        app.update();
        if done(app.world_mut()) {
            return Some(app.world().resource::<SimTick>().0);
        }
    }
    None
}

#[test]
fn a_vehicle_covers_its_data_speed() {
    let Some(dir) = data_dir() else { return };
    let mut app = app(&dir, one_tick());
    let (depot, _, armed) = forces(app.world().resource::<GameData>(), Faction::Eu);
    let def = app.world().resource::<GameData>().catalog.unit(&armed[0]).unwrap().clone();
    let movement = def.movement.clone().unwrap();
    let (speed, acceleration) = (movement.speed, movement.acceleration_factor);
    assert!(movement.acceleration != "Instant" && acceleration > 0.0, "{} accelerates", def.id);
    // Somewhere it can drive 150 m straight along +X, facing that way; a supply center keeps the
    // side in the match.
    let open = |nav: &cnc_sim::Nav, p: Vec2| {
        (0..=80).all(|i| nav.passable(Vec2n::from_vec2(p + Vec2::X * i as f32 * 2.0), Num::from_f32(movement.radius + 2.0)))
    };
    let nav = app.world().resource::<cnc_sim::Nav>();
    let from = (-4..=4)
        .flat_map(|x| (-4..=4).map(move |z| Vec2::new(x as f32 * 50.0 - 75.0, z as f32 * 50.0)))
        .find(|p| open(nav, *p))
        .expect("an open stretch of ground");
    let at = app.world().resource::<GameData>().ground_n(Vec2n::from_vec2(from)).to_vec3();
    let mut queue = app.world_mut().resource_mut::<CommandQueue>();
    queue.schedule(1, spawn(PlayerId(0), &def.id, at, -std::f32::consts::FRAC_PI_2));
    queue.schedule(1, spawn(PlayerId(0), &depot, Vec3::new(276.0, 0.0, -322.0), 0.0));
    run_to(&mut app, 1);
    let unit = ids_of(app.world_mut(), PlayerId(0), std::slice::from_ref(&def.id))[0];
    let order = OrderCommand::Move(Vec3n::from_vec3(at + Vec3::X * 150.0));
    app.world_mut().resource_mut::<CommandQueue>().schedule(2, SimCommand::player(PlayerId(0), CommandKind::Order { unit, order }));
    let x = |w: &mut World| w.query::<(&Pose, &SimId)>().iter(w).find(|(_, id)| **id == unit).map(|(pose, _)| pose.pos.x.to_f32()).unwrap();
    let start = x(app.world_mut());
    let secs = 3.0;
    until(&mut app, 1 + (secs * TICK_HZ as f32) as u64, |_| false);
    let travelled = x(app.world_mut()) - start;
    let expected = speed * secs - speed * speed / (2.0 * acceleration);
    assert!((travelled - expected).abs() <= speed * DT.to_f32(), "{}: travelled {travelled} m in {secs} s, expected {expected} m", def.id);
}

#[test]
fn a_harvester_is_built_in_its_build_time() {
    let Some(dir) = data_dir() else { return };
    let mut app = app(&dir, one_tick());
    let (depot, harvester, _) = forces(app.world().resource::<GameData>(), Faction::Eu);
    let build_time = app.world().resource::<GameData>().catalog.unit(&harvester).unwrap().build_time.unwrap();
    let start = app.world().resource::<GameData>().level.start_positions[0].to_vec3();
    let mut queue = app.world_mut().resource_mut::<CommandQueue>();
    queue.schedule(1, SimCommand::host(CommandKind::SetCredits { player: PlayerId(0), amount: 10_000 }));
    queue.schedule(1, spawn(PlayerId(0), &depot, start, 0.0));
    run_to(&mut app, 1);
    let producer = ids_of(app.world_mut(), PlayerId(0), std::slice::from_ref(&depot))[0];
    let enqueue = CommandKind::Enqueue { producer, unit: harvester.clone() };
    app.world_mut().resource_mut::<CommandQueue>().schedule(3, SimCommand::player(PlayerId(0), enqueue));
    let built = |w: &mut World| w.query::<&Unit>().iter(w).any(|u| u.def == harvester);
    let done = until(&mut app, 3000, built).expect("never built");
    assert_eq!(done, 3 + (build_time * TICK_HZ as f32).ceil() as u64 - 1, "{harvester}: {build_time} s queued on tick 3");
}

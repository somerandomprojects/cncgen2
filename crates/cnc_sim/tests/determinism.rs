//! The simulation alone, on a synthetic map with synthetic units (no game data): the same commands
//! give the same states tick for tick, however the frames that drive it are paced and whatever a
//! view does to its entities in between; and units move and builds finish at the rates their data
//! gives.

// The synthetic units and map are game data, written as `f32` like the game's.
#![allow(clippy::disallowed_types)]

use std::time::Duration;

use bevy::prelude::*;
use bevy::time::TimeUpdateStrategy;
use cnc_sim::blueprint::{
    BuildEntry, Collector, Cost, Distributor, Faction, Harvester as HarvesterDef, Movement, Production, UnitCatalog, UnitDef, UnitKind, WeaponDef,
};
use cnc_sim::checksum::state_hash;
use cnc_sim::economy::{HarvestState, Harvester, Income};
use cnc_sim::fb::{Archive, ArchiveIndex};
use cnc_sim::heightfield::Heightfield;
use cnc_sim::models::{ModelInfo, Models};
use cnc_sim::nav::NavGrid;
use cnc_sim::num::{Num, Vec2n, Vec3n};
use cnc_sim::players::{PlayerId, Players};
use cnc_sim::pose::Pose;
use cnc_sim::production::Credits;
use cnc_sim::weapon_fx::WeaponFx;
use cnc_sim::weapon_visuals::{Barrel, Mount, ShotVisual, WeaponVisual};
use cnc_sim::{CommandKind, CommandQueue, DT, GameData, Nav, OrderCommand, SimCommand, SimId, SimLevel, SimTick, TICK_HZ, Unit};

const TANK: &str = "test/tank";
const FACTORY: &str = "test/factory";
const DERRICK: &str = "test/derrick";
const HARVESTER: &str = "test/harvester";
const DEPOT: &str = "test/depot";
const P0: PlayerId = PlayerId(0);
const P1: PlayerId = PlayerId(1);

/// A tank's data: 10 m/s, 20 m/s² acceleration, a 40 m gun.
fn tank() -> UnitDef {
    UnitDef {
        id: TANK.into(),
        kind: UnitKind::Vehicle,
        art_path: Some("test/art/tank".into()),
        max_health: Some(300.0),
        cost: Cost { gold: 500, oil: 0 },
        build_time: Some(7.5),
        movement: Some(Movement {
            speed: 10.0,
            turn_rate: 3.0,
            turn_in_place_threshold_deg: 180.0,
            acceleration: "Fast".into(),
            acceleration_factor: 20.0,
            radius: 2.0,
            locomotion: "Treaded".into(),
            crusher: "NoCrushing".into(),
            air_ceiling: 0.0,
            pathfinding_type: None,
        }),
        weapons: vec![WeaponDef {
            name: "Gun".into(),
            enabled: true,
            range: 40.0,
            damage: 40,
            rate_of_fire: 1.5,
            target: "AllTargets".into(),
            direct_damage: true,
            ..default()
        }],
        ..default()
    }
}

fn factory() -> UnitDef {
    UnitDef {
        id: FACTORY.into(),
        kind: UnitKind::Structure,
        art_path: Some("test/art/factory".into()),
        max_health: Some(2000.0),
        production: Some(Production { build_list: vec![BuildEntry { product: TANK.into(), unlocked: true }], ..default() }),
        ..default()
    }
}

/// Pays 10 every second.
fn derrick() -> UnitDef {
    UnitDef {
        id: DERRICK.into(),
        kind: UnitKind::Structure,
        art_path: Some("test/art/derrick".into()),
        max_health: Some(800.0),
        distributor: Some(Distributor { resource: "Gold".into(), max_resources: 100_000, period: 1.0, amount: 10, autostart: true }),
        ..default()
    }
}

/// Carries 100 gold, unloading 50 a second after a second's engaging.
fn harvester() -> UnitDef {
    UnitDef {
        id: HARVESTER.into(),
        kind: UnitKind::Vehicle,
        art_path: Some("test/art/harvester".into()),
        max_health: Some(400.0),
        movement: tank().movement,
        harvester: Some(HarvesterDef {
            resource: "Gold".into(),
            capacity: 100,
            harvest_point_cost: 1,
            harvest_engage: 1.0,
            harvest_rate: 20.0,
            harvest_disengage: 1.0,
            deposit_engage: 1.0,
            deposit_rate: 50.0,
            deposit_disengage: 1.0,
        }),
        ..default()
    }
}

/// A supply center: harvesters unload 15 m in front of it.
fn depot() -> UnitDef {
    UnitDef {
        id: DEPOT.into(),
        kind: UnitKind::Structure,
        art_path: Some("test/art/factory".into()),
        max_health: Some(2000.0),
        collector: Some(Collector {
            resource: "Gold".into(),
            deposit_point: Vec3::new(0.0, 0.0, 15.0),
            wait_point: Vec3::new(0.0, 0.0, 25.0),
            wait_distance: 5.0,
            depositors: vec![HARVESTER.into()],
            ideal_harvesters: 3,
        }),
        ..default()
    }
}

/// The gun's visuals: three shots a volley, spaced 0.1..0.3 s apart, seven in ten hitting; the rest
/// land up to 6 m off. Drawing the spacing and the misses takes the simulation's random numbers.
fn gun() -> WeaponVisual {
    let shot = ShotVisual { speed: 120.0, repeat: 2, interval: (0.1, 0.3), hit_rate: 70, miss: [2.0, 0.0, 6.0, 40.0], ..default() };
    let mount = Mount { position: Vec3::new(0.0, 2.0, -2.0), rotation: Quat::IDENTITY, bone: None };
    WeaponVisual { barrels: vec![Barrel { mount, enabled: true, fire: Vec::new(), per_projectile: false, shots: vec![shot] }] }
}

fn model(key: &str, half: f32, height: f32) -> ModelInfo {
    ModelInfo {
        key: key.into(),
        art_path: key.into(),
        mesh: String::new(),
        skeleton: None,
        min: Vec3n::from_vec3(Vec3::new(-half, 0.0, -half)),
        max: Vec3n::from_vec3(Vec3::new(half, height, half)),
    }
}

/// A flat 600 m map with two players, and the simulation on it, driven by frames of `pace`.
fn app(pace: Duration) -> App {
    let mut catalog = UnitCatalog::default();
    for def in [tank(), factory(), derrick(), harvester(), depot()] {
        catalog.units.insert(def.id.clone(), def);
    }
    let level = SimLevel {
        heightfield: Heightfield { origin: Vec2::splat(-400.0), cell: 800.0, size: 2, heights: vec![0.0; 4] },
        start_positions: vec![Vec3n::new(Num::int(-150), Num::ZERO, Num::int(-150)), Vec3n::new(Num::int(150), Num::ZERO, Num::int(150))],
        ..default()
    };
    let archive = Archive::with_index(std::env::temp_dir(), ArchiveIndex::default());
    let data = GameData { archive, materials: default(), catalog, level, strings: default() };
    let cells = 150;
    let nav = NavGrid::from_blocked(Vec2n::splat(Num::int(-300)), Num::int(4), cells, cells, vec![false; cells * cells]);
    let mut players = Players::new();
    players.add(Faction::Eu, None, 1, 0, None);
    players.add(Faction::Gla, None, 2, 1, None);
    let mut app = App::new();
    app.add_plugins(MinimalPlugins)
        .insert_resource(data)
        .insert_resource(Nav(nav))
        .insert_resource(players)
        .insert_resource(TimeUpdateStrategy::ManualDuration(pace))
        .add_plugins(cnc_sim::plugin);
    let mut models = app.world_mut().resource_mut::<Models>();
    models.insert(model("test/art/tank", 2.0, 3.0));
    models.insert(model("test/art/factory", 12.0, 10.0));
    models.insert(model("test/art/derrick", 5.0, 8.0));
    models.insert(model("test/art/harvester", 2.0, 3.0));
    app.world_mut().resource_mut::<WeaponFx>().units.insert(TANK.into(), [("Gun".to_owned(), gun())].into());
    app
}

fn host(kind: CommandKind) -> SimCommand {
    SimCommand::host(kind)
}

fn spawn(player: PlayerId, name: &str, at: Vec3, yaw: f32) -> CommandKind {
    CommandKind::Spawn {
        player,
        name: name.into(),
        pose: Pose::from_transform(&Transform::from_translation(at).with_rotation(Quat::from_rotation_y(yaw))),
        clear: false,
        tag: 0,
    }
}

/// A short match: the player's base with a factory and a derrick, the enemy's derrick, two armies
/// of six tanks that meet in the middle, and two tanks built while they fight. Ids are handed out
/// in spawn order: the factory is 1, the derricks 2 and 3, the player's tanks 4..=9 and the
/// enemy's 10..=15.
fn script(queue: &mut CommandQueue) {
    queue.schedule(1, host(CommandKind::SetCredits { player: P0, amount: 5000 }));
    queue.schedule(1, host(spawn(P0, FACTORY, Vec3::new(-200.0, 0.0, -200.0), 0.0)));
    queue.schedule(1, host(spawn(P0, DERRICK, Vec3::new(-230.0, 0.0, -160.0), 0.0)));
    queue.schedule(1, host(spawn(P1, DERRICK, Vec3::new(230.0, 0.0, 160.0), 0.0)));
    // One a tick, so the entities the view spawns in between take turns with them.
    for (side, (player, base, yaw)) in [(P0, Vec3::new(-120.0, 0.0, -120.0), -2.35), (P1, Vec3::new(120.0, 0.0, 120.0), 0.79)].into_iter().enumerate()
    {
        for i in 0..6 {
            let at = base + Vec3::new((i % 3) as f32 * 9.0, 0.0, (i / 3) as f32 * 9.0);
            queue.schedule(2 + side as u64 * 6 + i, host(spawn(player, TANK, at, yaw)));
        }
    }
    let army = |first: u64| (first..first + 6).map(SimId).collect::<Vec<_>>();
    for (player, units) in [(P0, army(4)), (P1, army(10))] {
        for &unit in &units {
            queue.schedule(15, SimCommand::player(player, CommandKind::Order { unit, order: OrderCommand::Move(Vec3n::ZERO) }));
        }
        queue.schedule(15, SimCommand::player(player, CommandKind::GroupMove { units, target: Vec3n::ZERO }));
    }
    for _ in 0..2 {
        queue.schedule(20, SimCommand::player(P0, CommandKind::Enqueue { producer: SimId(1), unit: TANK.into() }));
    }
}

/// The state's hash every 10 ticks.
#[derive(Resource, Default)]
struct Hashes(Vec<(u64, u64)>);

fn record(world: &mut World) {
    let tick = world.resource::<SimTick>().0;
    if tick.is_multiple_of(10) {
        let hash = state_hash(world);
        world.resource_mut::<Hashes>().0.push((tick, hash));
    }
}

/// Does to the simulation's entities what a view does between ticks, differently every frame:
/// adds and removes its own components (moving them between archetypes) and spawns and despawns
/// entities of its own (so entity indices are reused in another order).
#[derive(Component)]
struct Drawn;

fn churn(mut commands: Commands, mut frame: Local<u64>, sim: Query<(Entity, &SimId)>, mut junk: Local<Vec<Entity>>) {
    *frame += 1;
    for (e, id) in &sim {
        if (id.0 + *frame).is_multiple_of(3) {
            commands.entity(e).insert(Drawn);
        } else {
            commands.entity(e).remove::<Drawn>();
        }
    }
    junk.push(commands.spawn(Drawn).id());
    if frame.is_multiple_of(2) {
        let at = (*frame as usize * 7) % junk.len();
        let e = junk.remove(at);
        commands.entity(e).despawn();
    }
}

/// Twenty game seconds.
const TICKS: u64 = 20 * TICK_HZ as u64;

/// Runs the match to `TICKS` with frames of `pace`, optionally churning like a view, and returns
/// the hashes.
fn run(pace: Duration, view: bool) -> Vec<(u64, u64)> {
    run_counting(pace, view).0
}

/// [`run`], and how many tanks each side has at the end.
fn run_counting(pace: Duration, view: bool) -> (Vec<(u64, u64)>, [usize; 2]) {
    let mut app = app(pace);
    app.init_resource::<Hashes>().add_systems(FixedLast, record);
    if view {
        app.add_systems(Update, churn);
    }
    script(&mut app.world_mut().resource_mut::<CommandQueue>());
    while app.world().resource::<SimTick>().0 < TICKS {
        app.update();
    }
    let left = [tanks(app.world_mut(), P0), tanks(app.world_mut(), P1)];
    (std::mem::take(&mut app.world_mut().resource_mut::<Hashes>().0).into_iter().filter(|(t, _)| *t <= TICKS).collect(), left)
}

/// Frames of exactly one tick, as `Time<Fixed>::from_hz` steps.
fn one_tick() -> Duration {
    Duration::from_secs_f64(1.0 / TICK_HZ as f64)
}

#[test]
fn the_same_commands_give_the_same_states() {
    let (first, left) = run_counting(one_tick(), false);
    let second = run(one_tick(), false);
    assert_eq!(first.len(), (TICKS / 10) as usize);
    assert_eq!(first, second);
    // The armies fought: of the twelve tanks and the two built, some were destroyed.
    assert!(left[0] + left[1] < 14, "tanks left: {left:?}");
    // Something happened: the armies moved and fought, so the states changed along the way.
    let distinct: std::collections::HashSet<u64> = first.iter().map(|(_, h)| *h).collect();
    assert!(distinct.len() > first.len() / 2, "{} distinct states in {}", distinct.len(), first.len());
}

/// The synthetic match's state hash on its last tick, recorded from a run: a golden value, not an
/// answer the rules give. It pins the simulation's exact arithmetic, so a platform, compiler or
/// optimisation level that computes a different state fails here. Change it only with a deliberate
/// change to the rules, the match or the hash, and say so in the commit.
#[cfg(not(feature = "float-sim"))]
const FINAL_HASH: u64 = 0xacb2_49c3_23f5_ce8f;

#[cfg(not(feature = "float-sim"))]
#[test]
fn the_match_ends_in_the_recorded_state() {
    let hashes = run(one_tick(), false);
    let (tick, hash) = *hashes.last().unwrap();
    assert_eq!(tick, TICKS);
    assert_eq!(hash, FINAL_HASH, "final state {hash:#018x}");
}

#[test]
fn frame_pacing_and_the_view_do_not_change_the_simulation() {
    let baseline = run(one_tick(), false);
    // 60 fps (no tick in some frames), several ticks a frame, and a view churning entities.
    for (pace, view) in [(Duration::from_micros(16_667), true), (Duration::from_millis(130), true), (one_tick(), true)] {
        assert_eq!(run(pace, view), baseline, "frames of {pace:?}, view {view}");
    }
}

/// Runs single ticks until `done` holds; returns the tick it first held after.
fn until(app: &mut App, limit: u64, mut done: impl FnMut(&mut World) -> bool) -> Option<u64> {
    while app.world().resource::<SimTick>().0 < limit {
        app.update();
        if done(app.world_mut()) {
            return Some(app.world().resource::<SimTick>().0);
        }
    }
    None
}

fn tanks(world: &mut World, player: PlayerId) -> usize {
    world.query::<(&Unit, &PlayerId)>().iter(world).filter(|(u, p)| u.def == TANK && **p == player).count()
}

#[test]
fn a_build_of_t_seconds_takes_t_times_the_tick_rate_ticks() {
    let mut app = app(one_tick());
    let build_time = tank().build_time.unwrap();
    let mut queue = app.world_mut().resource_mut::<CommandQueue>();
    queue.schedule(1, host(CommandKind::SetCredits { player: P0, amount: 5000 }));
    queue.schedule(1, host(spawn(P0, FACTORY, Vec3::new(-200.0, 0.0, -200.0), 0.0)));
    // Queued on tick 5, the build works from that tick on.
    queue.schedule(5, SimCommand::player(P0, CommandKind::Enqueue { producer: SimId(1), unit: TANK.into() }));
    let done = until(&mut app, 1000, |w| tanks(w, P0) == 1).expect("the tank was never built");
    let expected = 5 + (build_time * TICK_HZ as f32) as u64 - 1;
    assert_eq!(done, expected, "a {build_time} s build queued on tick 5");
}

#[test]
fn a_unit_covers_its_speed_less_what_accelerating_costs() {
    let mut app = app(one_tick());
    let movement = tank().movement.unwrap();
    let (speed, acceleration) = (movement.speed, movement.acceleration_factor);
    let mut queue = app.world_mut().resource_mut::<CommandQueue>();
    // Facing +X (yaw -90°), ordered 250 m along it; a structure keeps its side in the match.
    queue.schedule(1, host(spawn(P0, TANK, Vec3::new(-200.0, 0.0, 0.0), -std::f32::consts::FRAC_PI_2)));
    queue.schedule(1, host(spawn(P0, DERRICK, Vec3::new(-200.0, 0.0, -200.0), 0.0)));
    queue.schedule(
        2,
        SimCommand::player(P0, CommandKind::Order { unit: SimId(1), order: OrderCommand::Move(Vec3n::from_vec3(Vec3::new(50.0, 0.0, 0.0))) }),
    );
    let x = |w: &mut World| w.query::<(&Pose, &Unit)>().iter(w).find(|(_, u)| u.def == TANK).map(|(pose, _)| pose.pos.x.to_f32()).unwrap();
    until(&mut app, 1, |_| false);
    let start = x(app.world_mut());
    // Moving from tick 2. From rest: up to speed in S/a seconds, losing S²/2a metres to it; after
    // that, S a second.
    let secs = 5.0;
    until(&mut app, 1 + (secs * TICK_HZ as f32) as u64, |_| false);
    let travelled = x(app.world_mut()) - start;
    let expected = speed * secs - speed * speed / (2.0 * acceleration);
    // A tick's travel of slack for where in its tick the unit gets going.
    assert!((travelled - expected).abs() <= speed * DT.to_f32(), "travelled {travelled} m in {secs} s, expected {expected} m");
}

/// Where money came in, as the simulation tells the view.
#[derive(Resource, Default)]
struct Incomes(Vec<Income>);

fn record_income(mut income: MessageReader<Income>, mut seen: ResMut<Incomes>) {
    seen.0.extend(income.read().copied());
}

#[test]
fn a_harvester_ordered_to_a_supply_center_unloads_its_partial_load_there() {
    let mut app = app(one_tick());
    app.init_resource::<Incomes>().add_systems(FixedLast, record_income);
    let (near, far) = (Vec3::new(-100.0, 0.0, -100.0), Vec3::new(60.0, 0.0, -100.0));
    let mut queue = app.world_mut().resource_mut::<CommandQueue>();
    queue.schedule(1, host(CommandKind::SetCredits { player: P0, amount: 0 }));
    // Ids 1 and 2 are the supply centers, 3 the harvester, beside the nearer one.
    queue.schedule(1, host(spawn(P0, DEPOT, near, 0.0)));
    queue.schedule(1, host(spawn(P0, DEPOT, far, 0.0)));
    queue.schedule(1, host(spawn(P0, HARVESTER, near + Vec3::new(30.0, 0.0, 30.0), 0.0)));
    until(&mut app, 2, |_| false);
    // Part-way through a run: 40 of its 100 aboard, left where it stands.
    let world = app.world_mut();
    let mut harvesters = world.query::<&mut Harvester>();
    let mut h = harvesters.single_mut(world).unwrap();
    h.load = Num::int(40);
    h.state = HarvestState::Stopped;
    app.world_mut().resource_mut::<CommandQueue>().schedule(3, SimCommand::player(P0, CommandKind::Dock { harvester: SimId(3), depot: SimId(2) }));
    until(&mut app, 60 * TICK_HZ as u64, |w| !w.resource::<Incomes>().0.is_empty()).expect("the harvester never unloaded");
    let income = app.world().resource::<Incomes>().0[0];
    assert_eq!((income.player, income.amount), (P0, 40));
    assert!(income.at.to_vec3().xz().distance(far.xz()) < 1.0, "unloaded at {:?}, not the ordered supply center at {far:?}", income.at);
    assert_eq!(app.world().resource::<Credits>().0[0], 40);
    let world = app.world_mut();
    let (mut h, mut pose) = world.query::<(&mut Harvester, &mut Pose)>().single_mut(world).unwrap();
    assert_eq!(h.load, Num::ZERO);
    // From then on it uses that supply center, even back beside the other one with its next load.
    h.load = Num::int(25);
    h.state = HarvestState::Idle;
    *pose = Pose::from_transform(&Transform::from_translation(near + Vec3::new(30.0, 0.0, 30.0)));
    let tick = app.world().resource::<SimTick>().0;
    until(&mut app, tick + 60 * TICK_HZ as u64, |w| w.resource::<Incomes>().0.len() > 1).expect("the harvester never unloaded again");
    let income = app.world().resource::<Incomes>().0[1];
    assert_eq!(income.amount, 25);
    assert!(income.at.to_vec3().xz().distance(far.xz()) < 1.0, "unloaded at {:?}, not its supply center at {far:?}", income.at);
}

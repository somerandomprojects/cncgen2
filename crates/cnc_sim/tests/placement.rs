//! Placing structures, on a synthetic map (no game data): the placement rule refuses structures,
//! cliffs, solid props, enemy units and what the player can't pay for; props that structures crush
//! don't stand in the way and are cleared; a derrick needs a free oil well. The place-structure
//! command founds a site only where the rule allows, and otherwise reports why.

// The synthetic units, props and map are game data, written as `f32` like the game's.
#![allow(clippy::disallowed_types)]

use bevy::ecs::system::RunSystemOnce;
use bevy::prelude::*;
use bevy::time::TimeUpdateStrategy;
use cnc_sim::blueprint::{BuildEntry, Cost, Faction, GridVolume, Movement, Production, UnitCatalog, UnitDef, UnitKind};
use cnc_sim::construction::UnderConstruction;
use cnc_sim::economy::OilWell;
use cnc_sim::fb::{Archive, ArchiveIndex};
use cnc_sim::heightfield::Heightfield;
use cnc_sim::models::{ModelInfo, Models};
use cnc_sim::nav::{Footprint, MAP_OBSTACLE, NavGrid};
use cnc_sim::num::{Angle, Num, Vec2n, Vec3n};
use cnc_sim::placement::{PlacementError, PlacementRejected, PlacementRules, SiteCheck};
use cnc_sim::players::{PlayerId, Players};
use cnc_sim::pose::Pose;
use cnc_sim::production::Credits;
use cnc_sim::props::Prop;
use cnc_sim::{CommandKind, CommandQueue, GameData, Nav, SimCommand, SimId, SimLevel, SimTick, Unit};

const BARRACKS: &str = "test/barracks";
const DERRICK: &str = "test/derrick";
const DOZER: &str = "test/dozer";
const TANK: &str = "test/tank";
const P0: PlayerId = PlayerId(0);
const P1: PlayerId = PlayerId(1);
/// What the barracks costs, and what the player has: enough for one.
const PRICE: i64 = 500;
const MONEY: i64 = 800;

/// An unturned square of half-width `half` at `center`.
fn square(center: Vec2, half: f32) -> Footprint {
    Footprint { center: Vec2n::from_vec2(center), half_extents: Vec2n::splat(Num::from_f32(half)), angle: Angle::ZERO }
}

/// A 12 m square structure: 3 × 3 cells of the 4 m build grid.
fn barracks() -> UnitDef {
    UnitDef {
        id: BARRACKS.into(),
        kind: UnitKind::Structure,
        art_path: Some("test/art/barracks".into()),
        max_health: Some(1000.0),
        cost: Cost { gold: PRICE, oil: 0 },
        build_time: Some(10.0),
        footprint: vec![GridVolume { half_extents: Vec3::new(6.0, 0.5, 6.0), offset: Vec3::ZERO }],
        ..default()
    }
}

fn derrick() -> UnitDef {
    UnitDef {
        id: DERRICK.into(),
        art_path: Some("test/art/derrick".into()),
        built_on_existing: true,
        footprint: vec![GridVolume { half_extents: Vec3::new(4.0, 0.5, 4.0), offset: Vec3::ZERO }],
        ..barracks()
    }
}

fn vehicle(id: &str) -> UnitDef {
    UnitDef {
        id: id.into(),
        kind: UnitKind::Vehicle,
        art_path: Some("test/art/vehicle".into()),
        max_health: Some(300.0),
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
        ..default()
    }
}

fn dozer() -> UnitDef {
    let build_list = [BARRACKS, DERRICK].map(|s| BuildEntry { product: s.into(), unlocked: true }).to_vec();
    UnitDef { production: Some(Production { build_list, ..default() }), ..vehicle(DOZER) }
}

fn model(key: &str, half: f32) -> ModelInfo {
    ModelInfo {
        key: key.into(),
        art_path: key.into(),
        mesh: String::new(),
        skeleton: None,
        min: Vec3n::from_vec3(Vec3::new(-half, 0.0, -half)),
        max: Vec3n::from_vec3(Vec3::new(half, 6.0, half)),
    }
}

/// Where things are, in the grid's 4 m cells (cell edges on multiples of 4 m).
const CLIFF: Vec2 = Vec2::new(-100.0, 100.0);
const ROCK: Vec2 = Vec2::new(100.0, 100.0);
/// The enemy's barracks: its 12 m square covers three grid cells each way.
const STRUCTURE: Vec2 = Vec2::new(-98.0, -98.0);
const CRATE: Vec2 = Vec2::new(0.0, 100.0);
const SOLID_PROP: Vec2 = Vec2::new(52.0, 100.0);
const WELL: Vec2 = Vec2::new(150.0, -150.0);
const ENEMY: Vec2 = Vec2::new(100.0, -100.0);
const FRIEND: Vec2 = Vec2::new(150.0, 0.0);

/// A flat 400 m map: a patch of cliff, a rock of the map's own, a structure, two breakable props
/// (a crate structures crush and a solid one), an oil well, an enemy tank and one of ours, and our
/// dozer; every entity spawned, ready to place.
fn app() -> App {
    let mut catalog = UnitCatalog::default();
    let crate_def = UnitDef { id: "test/crate".into(), ..default() };
    for def in [barracks(), derrick(), dozer(), vehicle(TANK), crate_def] {
        catalog.units.insert(def.id.clone(), def);
    }
    let level = SimLevel { heightfield: Heightfield { origin: Vec2::splat(-200.0), cell: 400.0, size: 2, heights: vec![0.0; 4] }, ..default() };
    let archive = Archive::with_index(std::env::temp_dir(), ArchiveIndex::default());
    let data = GameData { archive, materials: default(), catalog, level, strings: default() };
    let (cells, cell, origin) = (100, 4.0, Vec2::splat(-200.0));
    // An 8 × 8 m patch of steep ground.
    let mut cliff = vec![false; cells * cells];
    for (x, y) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
        let (col, row) = (((CLIFF.x - origin.x) / cell) as usize + x, ((CLIFF.y - origin.y) / cell) as usize + y);
        cliff[row * cells + col] = true;
    }
    let mut nav = NavGrid::from_cliffs(Vec2n::from_vec2(origin), Num::from_f32(cell), cells, cells, cliff);
    nav.set_prop_obstacles(&[(MAP_OBSTACLE, square(ROCK + 2.0, 3.0), true)]);
    let mut players = Players::new();
    players.add(Faction::Eu, None, 1, 0, None);
    players.add(Faction::Gla, None, 2, 1, None);
    let mut app = App::new();
    app.add_plugins(MinimalPlugins)
        .insert_resource(data)
        .insert_resource(Nav(nav))
        .insert_resource(players)
        .insert_resource(TimeUpdateStrategy::ManualDuration(std::time::Duration::from_secs_f64(1.0 / cnc_sim::TICK_HZ as f64)))
        .add_plugins(cnc_sim::plugin);
    let mut models = app.world_mut().resource_mut::<Models>();
    models.insert(model("test/art/barracks", 6.0));
    models.insert(model("test/art/derrick", 4.0));
    models.insert(model("test/art/vehicle", 2.0));
    let world = app.world_mut();
    world.resource_mut::<Credits>().0[P0.index()] = MONEY;
    for (crushed, at) in [(true, CRATE), (false, SOLID_PROP)] {
        let prop = Prop {
            def: "test/crate".into(),
            hp: Num::int(100),
            half: Vec2n::splat(Num::ratio(3, 2)),
            center: Vec3n::ZERO,
            crushable: None,
            crush_on_placement: crushed,
            breaking_speed: None,
            hit_from: None,
            obstacle: Some(square(at + 2.0, 1.5)),
            scale: Vec3n::new(Num::ONE, Num::ONE, Num::ONE),
        };
        let e = world.spawn((Pose::at(Vec3n::from_vec3((at + 2.0).extend(0.0).xzy())), prop)).id();
        let id = *world.get::<SimId>(e).unwrap();
        world.resource_mut::<Nav>().0.set_prop_obstacles(&[(id.0, square(at + 2.0, 1.5), true)]);
    }
    world.spawn((Pose::at(Vec3n::from_vec3(WELL.extend(0.0).xzy())), OilWell { oil: 1000, derrick: None }, SimId::default()));
    let mut queue = world.resource_mut::<CommandQueue>();
    for (player, name, at) in [(P0, DOZER, Vec2::new(0.0, 0.0)), (P1, BARRACKS, STRUCTURE), (P1, TANK, ENEMY), (P0, TANK, FRIEND)] {
        let pose = Pose::at(Vec3n::from_vec3(at.extend(0.0).xzy()));
        queue.schedule(1, SimCommand::host(CommandKind::Spawn { player, name: name.into(), pose, clear: false, tag: 0 }));
    }
    while app.world().resource::<SimTick>().0 < 1 {
        app.update();
    }
    app
}

fn check(app: &mut App, structure: &str, at: Vec2) -> SiteCheck {
    let structure = structure.to_owned();
    app.world_mut().run_system_once(move |rules: PlacementRules| rules.check(P0, &structure, Vec2n::from_vec2(at), 0, 0, &[])).unwrap()
}

fn dozer_id(app: &mut App) -> SimId {
    let world = app.world_mut();
    world.query::<(&SimId, &Unit)>().iter(world).find(|(_, u)| u.def == DOZER).map(|(id, _)| *id).unwrap()
}

/// Orders the dozer to place `structure` at `at` and runs the tick; whether a site was founded,
/// and the rejection, if any.
fn place(app: &mut App, structure: &str, at: Vec2) -> (bool, Option<PlacementRejected>) {
    let builder = dozer_id(app);
    let command = CommandKind::FoundSite { builder, structure: structure.into(), at: Vec2n::from_vec2(at), quarter_turns: 0 };
    app.world_mut().resource_mut::<CommandQueue>().push(SimCommand::player(P0, command));
    let sites = |app: &mut App| app.world_mut().query::<&UnderConstruction>().iter(app.world()).count();
    let before = sites(app);
    let tick = app.world().resource::<SimTick>().0;
    while app.world().resource::<SimTick>().0 == tick {
        app.update();
    }
    let rejected = app.world().resource::<Messages<PlacementRejected>>().iter_current_update_messages().last().cloned();
    (sites(app) > before, rejected)
}

#[test]
fn open_ground_is_valid_and_founds_a_paid_site() {
    let mut app = app();
    let ok = check(&mut app, BARRACKS, Vec2::new(1.0, -41.0));
    assert_eq!(ok.error, None);
    assert_eq!(ok.at, Vec2n::from_vec2(Vec2::new(2.0, -42.0)), "snapped so its cells sit on the 4 m grid");
    assert_eq!(ok.cells.len(), 9);
    assert!(ok.cells.iter().all(|(_, open)| *open));
    let (founded, rejected) = place(&mut app, BARRACKS, Vec2::new(1.0, -41.0));
    assert!(founded && rejected.is_none());
    assert_eq!(app.world().resource::<Credits>().0[P0.index()], MONEY - PRICE);
}

#[test]
fn an_existing_structure_blocks_the_cells_it_stands_on() {
    let mut app = app();
    // Two cells east of the enemy's barracks, ours overlaps it by a column of three cells (its
    // obstacle may reach a column further, where its edge lies on a cell boundary).
    let c = check(&mut app, BARRACKS, STRUCTURE + Vec2::new(8.0, 0.0));
    assert_eq!(c.error, Some(PlacementError::Structure));
    let blocked = c.cells.iter().filter(|(_, open)| !open).count();
    assert!(blocked == 3 || blocked == 6, "{blocked} blocked: {c:?}");
    // Clear of it, the same structure fits.
    assert_eq!(check(&mut app, BARRACKS, STRUCTURE + Vec2::new(20.0, 0.0)).error, None);
}

#[test]
fn cliffs_and_the_maps_rocks_block() {
    let mut app = app();
    assert_eq!(check(&mut app, BARRACKS, CLIFF).error, Some(PlacementError::Cliff));
    assert_eq!(check(&mut app, BARRACKS, ROCK).error, Some(PlacementError::Obstacle));
    assert_eq!(check(&mut app, BARRACKS, Vec2::new(198.0, 0.0)).error, Some(PlacementError::OffMap));
}

#[test]
fn a_prop_structures_crush_is_no_obstacle_and_is_cleared() {
    let mut app = app();
    assert_eq!(check(&mut app, BARRACKS, CRATE).error, None);
    assert_eq!(check(&mut app, BARRACKS, SOLID_PROP).error, Some(PlacementError::Obstacle));
    let (founded, _) = place(&mut app, BARRACKS, CRATE);
    assert!(founded);
    app.update();
    app.update();
    let world = app.world_mut();
    let crushed: Vec<bool> = world.query::<&Prop>().iter(world).map(|p| p.crush_on_placement).collect();
    assert_eq!(crushed, [false], "the crate under the site broke; the solid prop stands");
}

#[test]
fn enemy_units_block_and_our_own_make_way() {
    let mut app = app();
    assert_eq!(check(&mut app, BARRACKS, ENEMY).error, Some(PlacementError::EnemyUnit));
    assert_eq!(check(&mut app, BARRACKS, FRIEND).error, None);
}

#[test]
fn a_placement_the_player_cannot_pay_for_is_refused() {
    let mut app = app();
    assert!(place(&mut app, BARRACKS, Vec2::new(-40.0, 0.0)).0);
    // 300 left: not enough for another.
    assert_eq!(check(&mut app, BARRACKS, Vec2::new(40.0, 0.0)).error, Some(PlacementError::Unaffordable));
    let (founded, rejected) = place(&mut app, BARRACKS, Vec2::new(40.0, 0.0));
    assert!(!founded);
    assert_eq!(rejected.map(|r| r.reason), Some(PlacementError::Unaffordable));
    assert_eq!(app.world().resource::<Credits>().0[P0.index()], MONEY - PRICE);
}

#[test]
fn a_rejected_placement_founds_nothing_and_says_why() {
    let mut app = app();
    let (founded, rejected) = place(&mut app, BARRACKS, CLIFF);
    assert!(!founded);
    let rejected = rejected.expect("a rejection");
    assert_eq!((rejected.player, rejected.reason), (P0, PlacementError::Cliff));
    assert_eq!(app.world().resource::<Credits>().0[P0.index()], MONEY, "nothing paid");
}

#[test]
fn a_derrick_needs_a_free_oil_well_and_snaps_onto_it() {
    let mut app = app();
    assert_eq!(check(&mut app, DERRICK, Vec2::new(0.0, -150.0)).error, Some(PlacementError::NoOilWell));
    let near = check(&mut app, DERRICK, WELL + Vec2::new(12.0, -7.0));
    assert_eq!((near.error, near.at), (None, Vec2n::from_vec2(WELL)));
    let (founded, _) = place(&mut app, DERRICK, WELL + Vec2::new(12.0, -7.0));
    assert!(founded);
    assert_eq!(check(&mut app, DERRICK, WELL).error, Some(PlacementError::NoOilWell), "the well is taken");
}

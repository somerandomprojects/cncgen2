//! Construction: a structure placed where the rules allow (see `placement`) is founded as a site,
//! then the builder drives to the site's edge and raises the building over its build time.

use bevy::prelude::*;

use crate::num::{Num, Vec2n, Vec3n};
use crate::pose::{Pose, yaw_facing};

use super::animation::WorkClip;
use super::economy::{HarvestOrder, OilWell, OnWell};
use super::models::Models;
use super::orders::{Order, OrderKind};
use super::placement::{PlacementRejected, PlacementRules};
use super::production::{Credits, Producer, build_time, cost};
use super::units::{Health, MoveTarget, PlayerId, Structure, Unit, footprint, spawn_unit};
use super::{DT, GameData, Nav, Step, ticks};
use crate::blueprint::GridVolume;
use crate::nav::Footprint;

/// `RtsBuildGridSettings.CellSize` (`default/settings_win32`): structures sit on a 4 m grid.
pub const CELL: Num = Num::int(4);
/// How close a builder must be to the site's edge to work on it, m.
const BUILD_REACH: Num = Num::int(15);
/// Gap between a working builder and the site's footprint, m.
const BUILD_GAP: Num = Num::int(2);
/// How far from the cursor a derrick snaps onto an oil well, m.
pub const WELL_SNAP: Num = Num::int(30);
/// The construction unit's work clips: deploying its crane (`A2Bd`, where the rig has one), the
/// building loop (`Bld`) and stowing it again (`B2At`).
const BUILD_CLIP: WorkClip = WorkClip { suffixes: &["_blda"], looping: true, fit: None, intro: &["_a2bda"], outro: &["_b2ata"] };

/// A local XZ offset turned by `quarter_turns` × 90° about +Y, exactly.
fn turn(v: Vec2n, quarter_turns: i32) -> Vec2n {
    match quarter_turns.rem_euclid(4) {
        0 => v,
        1 => Vec2n::new(v.y, -v.x),
        2 => -v,
        _ => Vec2n::new(-v.y, v.x),
    }
}

/// `v` on the nearest build-grid line in each axis.
fn on_grid(v: Vec2n) -> Vec2n {
    Vec2n::new((v.x / CELL).round() * CELL, (v.y / CELL).round() * CELL)
}

/// The local XZ box a footprint's volumes cover: min and max corners.
fn footprint_bounds(volumes: &[GridVolume]) -> Option<(Vec2n, Vec2n)> {
    volumes
        .iter()
        .map(|v| {
            let (offset, half) = (Vec3n::from_vec3(v.offset), Vec3n::from_vec3(v.half_extents));
            ((offset - half).xz(), (offset + half).xz())
        })
        .reduce(|a, b| (a.0.min(b.0), a.1.max(b.1)))
}

/// Where a structure turned by `quarter_turns` sits for the cursor at `cursor`: its footprint
/// centred on the cursor as near as the build grid allows, with every cell on the grid.
pub fn snap_site(volumes: &[GridVolume], cursor: Vec2n, quarter_turns: i32) -> Vec2n {
    let Some((min, max)) = footprint_bounds(volumes) else { return on_grid(cursor) };
    let corners = [turn(min, quarter_turns), turn(max, quarter_turns)];
    let low = corners[0].min(corners[1]);
    let centre = turn((min + max) * Num::HALF, quarter_turns);
    let corner = cursor - centre + low;
    on_grid(corner) - low
}

/// Centres of the build-grid cells a footprint covers when its origin is at `at`, turned by
/// `quarter_turns`.
pub fn footprint_cells(volumes: &[GridVolume], at: Vec2n, quarter_turns: i32) -> Vec<Vec2n> {
    let mut cells: Vec<Vec2n> = Vec::new();
    for v in volumes {
        let Some((min, max)) = footprint_bounds(std::slice::from_ref(v)) else { continue };
        let count = |span: Num| (span / CELL).round_int().max(1);
        for i in 0..count(max.x - min.x) {
            for j in 0..count(max.y - min.y) {
                let local = min + (Vec2n::new(Num::from_int(i), Num::from_int(j)) + Vec2n::splat(Num::HALF)) * CELL;
                let centre = at + turn(local, quarter_turns);
                if !cells.iter().any(|c| c.distance_squared(centre) < Num::ratio(1, 100)) {
                    cells.push(centre);
                }
            }
        }
    }
    cells
}

/// The point a builder works from: just outside the site's footprint on the side nearest to it.
pub fn build_spot(site: &Footprint, from: Vec2n, clearance: Num) -> Vec2n {
    let (center, h) = (site.center, site.half_extents);
    let (s, c) = site.angle.sin_cos();
    let (ax, az) = (Vec2n::new(c, -s), Vec2n::new(s, c));
    let rel = from - center;
    let local = Vec2n::new(rel.dot(ax), rel.dot(az));
    let clamped = local.clamp(-h, h);
    let inside = clamped == local;
    // The side a coordinate is on, the middle counting as the positive one.
    let side = |v: Num| if v < Num::ZERO { -Num::ONE } else { Num::ONE };
    // Inside the footprint: out through the nearest edge.
    let edge = if inside {
        if h.x - local.x.abs() < h.y - local.y.abs() { Vec2n::new(h.x * side(local.x), local.y) } else { Vec2n::new(local.x, h.y * side(local.y)) }
    } else {
        clamped
    };
    let outward = if inside { edge - local } else { local - edge }.normalize_or(Vec2n::X);
    let spot = edge + outward * clearance;
    center + ax * spot.x + az * spot.y
}

/// A square footprint of half-width `half` at `at`, unturned: a site whose blueprint is unknown.
fn square_footprint(at: Vec3n, half: Num) -> Footprint {
    let corner = Vec3n::new(half, Num::ZERO, half);
    footprint(-corner, corner, &Pose::at(at))
}

/// `player` asks for `structure` to be built by `builder` for the cursor at `cursor` (ground XZ),
/// turned by `quarter_turns`; checked against the placement rules before a site is founded.
#[derive(Message, Clone, Debug)]
pub struct PlaceStructure {
    pub player: PlayerId,
    pub builder: Entity,
    pub structure: String,
    pub cursor: Vec2n,
    pub quarter_turns: i32,
}

/// Lay out a site for `structure` at `transform` (on `well`, for a derrick) and have `builder`
/// construct it: a placement the rules allowed.
#[derive(Message)]
pub struct FoundSite {
    pub builder: Entity,
    pub structure: String,
    pub pose: Pose,
    pub well: Option<Entity>,
}

/// A structure being built; it does nothing until finished.
#[derive(Component)]
pub struct UnderConstruction {
    /// 0..1: `worked` of `total` ticks.
    pub progress: Num,
    worked: u64,
    /// Ticks the build takes: its build time × `TICK_HZ`.
    total: u64,
    /// Model height, for the rise-from-the-ground animation.
    pub height: Num,
    /// Whether it rose this frame: a builder is at work on it (or it raises itself). An abandoned
    /// site keeps its progress, and its build-up effects stop until someone resumes it.
    pub active: bool,
}

impl UnderConstruction {
    pub fn new(build_time: Num, height: Num) -> Self {
        UnderConstruction { progress: Num::ZERO, worked: 0, total: ticks(build_time).max(1), height, active: false }
    }

    /// A tick of work; whether that finished it.
    fn work(&mut self) -> bool {
        self.worked = (self.worked + 1).min(self.total);
        self.progress = Num::from_int(self.worked as i64) / Num::from_int(self.total as i64);
        self.worked >= self.total
    }
}

/// The site a builder is working on.
#[derive(Component)]
pub struct Constructing(pub Entity);

/// A site founded by a structure (a tunnel entrance placing an exit): it raises itself.
#[derive(Component)]
pub struct SelfBuilt;

pub fn plugin(app: &mut App) {
    app.add_message::<PlaceStructure>()
        .add_message::<FoundSite>()
        .add_message::<PlacementRejected>()
        .add_systems(FixedUpdate, (validate_sites, found_sites).chain().after(Step::Input).before(Step::Movement))
        .add_systems(FixedUpdate, resume.in_set(Step::Input).after(super::orders::apply_moves))
        .add_systems(FixedUpdate, (construct, self_build).in_set(Step::Combat));
}

/// Checks the tick's placements against the rules, in order: allowed ones are founded, the rest
/// rejected with their reason. Placements earlier in the tick count against the player's money
/// and claim their oil wells.
fn validate_sites(
    mut requests: MessageReader<PlaceStructure>,
    data: Res<GameData>,
    rules: PlacementRules,
    mut found: MessageWriter<FoundSite>,
    mut rejected: MessageWriter<PlacementRejected>,
) {
    let mut spent = [0i64; super::players::SLOTS];
    let mut taken = Vec::new();
    for req in requests.read() {
        let check = rules.check(req.player, &req.structure, req.cursor, req.quarter_turns, spent[req.player.index()], &taken);
        if let Some(reason) = check.error {
            info!("{:?} can't place {} at {:.0}: {reason:?}", req.player, super::command::short(&req.structure), check.at.to_vec2());
            rejected.write(PlacementRejected { player: req.player, structure: req.structure.clone(), at: check.at, reason });
            continue;
        }
        spent[req.player.index()] += cost(&data, &req.structure);
        taken.extend(check.well);
        let pose = Pose::at(data.ground_n(check.at)).with_yaw(check.yaw());
        found.write(FoundSite { builder: req.builder, structure: req.structure.clone(), pose, well: check.well });
    }
}

/// The site's footprint on the ground: its build-grid volumes where the data has them, else the
/// model's bounds.
pub fn site_footprint(def: &crate::blueprint::UnitDef, model: Option<(Vec3n, Vec3n)>, transform: &Pose) -> Footprint {
    match (footprint_bounds(&def.footprint), model) {
        (Some((min, max)), _) => footprint(min.extend_xz(Num::ZERO), max.extend_xz(Num::ZERO), transform),
        (None, Some((min, max))) => footprint(min, max, transform),
        (None, None) => square_footprint(transform.pos, Num::int(10)),
    }
}

/// Pays for a structure, lays out its site and sends the builder to it.
#[allow(clippy::too_many_arguments)]
fn found_sites(
    mut commands: Commands,
    mut requests: MessageReader<FoundSite>,
    data: Res<GameData>,
    mut nav: ResMut<Nav>,
    mut credits: ResMut<Credits>,
    mut models: ResMut<Models>,
    mut ids: ResMut<crate::SimIds>,
    builders: Query<(&Pose, &Unit, &PlayerId, Has<Structure>)>,
    mut wells: Query<&mut OilWell>,
    mut stop_harvesting: MessageWriter<HarvestOrder>,
) {
    for req in requests.read() {
        let (Ok((builder_tf, builder_unit, &team, builder_is_structure)), Some(def)) = (builders.get(req.builder), data.catalog.unit(&req.structure))
        else {
            continue;
        };
        credits.0[team.index()] -= cost(&data, &req.structure);
        let Some(site) = spawn_unit(&mut commands, &data, &mut nav, &mut models, &mut ids, def, team, req.pose) else {
            continue;
        };
        info!("{team:?} founded {} at {:.0?}", def.id.rsplit('/').next().unwrap_or(&def.id), req.pose.pos.to_vec3());
        if let Some(well) = req.well {
            if let Ok(mut w) = wells.get_mut(well) {
                w.derrick = Some(site);
            }
            commands.entity(site).insert(OnWell(well));
        }
        let model = def.art_path.as_deref().and_then(|art| models.peek(art));
        let height = model.map_or(Num::int(20), |m| m.max.y);
        let max_hp = def.max_health.map_or(Num::int(500), Num::from_f32);
        commands
            .entity(site)
            .remove::<Producer>()
            .insert((UnderConstruction::new(build_time(&data, &def.id), height), Health { hp: max_hp * Num::ratio(1, 10), max: max_hp }));
        if builder_is_structure {
            commands.entity(site).insert(SelfBuilt);
            continue;
        }
        // The builder drives to the side of the site nearest to it.
        let site_fp = site_footprint(def, model.map(|m| (m.min, m.max)), &req.pose);
        send_builder(&mut commands, &data, &mut stop_harvesting, req.builder, builder_tf, builder_unit, site, &site_fp);
    }
}

/// Sends a builder to work on `site` from the side of its footprint nearest to it.
#[allow(clippy::too_many_arguments)]
fn send_builder(
    commands: &mut Commands,
    data: &GameData,
    stop_harvesting: &mut MessageWriter<HarvestOrder>,
    builder: Entity,
    builder_tf: &Pose,
    builder_unit: &Unit,
    site: Entity,
    site_fp: &Footprint,
) {
    let approach = build_spot(site_fp, builder_tf.pos.xz(), builder_unit.radius + BUILD_GAP);
    commands.entity(builder).insert((Constructing(site), MoveTarget(Some(data.ground_n(approach)))));
    // A worker that also gathers (GLA's) drops its harvesting run, which would steer it back.
    stop_harvesting.write(HarvestOrder { harvester: builder, node: None, depot: None });
}

/// Construction units ordered onto an unfinished structure of their own or an ally's take up its
/// building where it stopped, one builder at a time (see `orders::context_order`).
#[allow(clippy::type_complexity)]
fn resume(
    mut commands: Commands,
    mut orders: MessageReader<Order>,
    data: Res<GameData>,
    models: Res<Models>,
    players: Res<super::players::Players>,
    builders: Query<(&Pose, &Unit, &PlayerId), With<super::units::Builder>>,
    sites: Query<(&Pose, &Unit, &PlayerId), (With<UnderConstruction>, Without<SelfBuilt>)>,
    working: Query<(Entity, &Constructing)>,
    mut stop_harvesting: MessageWriter<HarvestOrder>,
) {
    for order in orders.read() {
        let OrderKind::Resume(site) = order.kind else { continue };
        let (Ok((tf, unit, owner)), Ok((site_tf, site_unit, site_owner))) = (builders.get(order.unit), sites.get(site)) else { continue };
        if !players.allied(*owner, *site_owner) || working.iter().any(|(b, c)| b != order.unit && c.0 == site) {
            continue;
        }
        let def = data.catalog.unit(&site_unit.def);
        let model = def.and_then(|d| d.art_path.as_deref()).and_then(|a| models.peek(a)).map(|m| (m.min, m.max));
        let site_fp = match def {
            Some(d) => site_footprint(d, model, site_tf),
            None => square_footprint(site_tf.pos, site_unit.radius),
        };
        send_builder(&mut commands, &data, &mut stop_harvesting, order.unit, tf, unit, site, &site_fp);
    }
}

/// Builders at their site raise it over its build time, facing it and playing their build
/// clips; one sent elsewhere (or whose site is gone) stops.
#[allow(clippy::type_complexity)]
fn construct(
    mut commands: Commands,
    data: Res<GameData>,
    models: Res<Models>,
    mut builders: Query<
        (Entity, &crate::SimId, &mut Pose, &Unit, Option<&Constructing>, &MoveTarget, Option<&WorkClip>),
        With<super::units::Builder>,
    >,
    mut sites: Query<(Entity, &Pose, &Unit, &mut UnderConstruction, &mut Health), (Without<super::units::Builder>, Without<SelfBuilt>)>,
) {
    let mut worked = Vec::new();
    for (builder, _, mut tf, unit, constructing, mv, clip) in builders.iter_mut().sort::<&crate::SimId>() {
        let building = clip == Some(&BUILD_CLIP);
        let Some(constructing) = constructing else {
            if building {
                commands.entity(builder).remove::<WorkClip>();
            }
            continue;
        };
        let Ok((_, site_tf, site_unit, mut site, mut health)) = sites.get_mut(constructing.0) else {
            commands.entity(builder).remove::<Constructing>();
            continue;
        };
        let def = data.catalog.unit(&site_unit.def);
        let model = def.and_then(|d| d.art_path.as_deref()).and_then(|a| models.peek(a)).map(|m| (m.min, m.max));
        let site_fp = match def {
            Some(d) => site_footprint(d, model, site_tf),
            None => square_footprint(site_tf.pos, site_unit.radius),
        };
        let spot = build_spot(&site_fp, tf.pos.xz(), unit.radius + BUILD_GAP);
        // Out of reach of the site: drive back to it.
        if tf.pos.xz().distance(spot) > BUILD_REACH {
            if mv.0.is_none() {
                commands.entity(builder).insert(MoveTarget(Some(data.ground_n(spot))));
            }
            if building {
                commands.entity(builder).remove::<WorkClip>();
            }
            continue;
        }
        // Still driving up to the spot.
        if mv.0.is_some() {
            if tf.pos.xz().distance(spot) > unit.radius {
                continue;
            }
            commands.entity(builder).insert(MoveTarget(None));
        }
        if let Some(dir) = (site_tf.pos - tf.pos).xz().try_normalize() {
            tf.yaw = tf.yaw.toward(yaw_facing(dir), unit.turn_rate * DT);
        }
        if !building {
            commands.entity(builder).insert(BUILD_CLIP);
        }
        let done = site.work();
        health.hp = (health.hp + health.max * Num::ratio(9, 10) / Num::from_int(site.total as i64)).min(health.max);
        worked.push(constructing.0);
        if done {
            commands.entity(constructing.0).remove::<UnderConstruction>();
            if let Some(producer) = def.and_then(|def| Producer::of(&data, def, site_tf, site_unit.radius + Num::int(40))) {
                commands.entity(constructing.0).insert(producer);
            }
            commands.entity(builder).remove::<(Constructing, WorkClip)>();
        }
    }
    for (e, .., mut site, _) in &mut sites {
        let active = worked.contains(&e);
        if site.active != active {
            site.active = active;
        }
    }
}

fn self_build(
    mut commands: Commands,
    data: Res<GameData>,
    mut sites: Query<(Entity, &Pose, &Unit, &mut UnderConstruction, &mut Health), With<SelfBuilt>>,
) {
    for (e, tf, unit, mut site, mut health) in &mut sites {
        site.active = true;
        let done = site.work();
        health.hp = (health.hp + health.max * Num::ratio(9, 10) / Num::from_int(site.total as i64)).min(health.max);
        if done {
            commands.entity(e).remove::<(UnderConstruction, SelfBuilt)>();
            if let Some(producer) = data.catalog.unit(&unit.def).and_then(|def| Producer::of(&data, def, tf, unit.radius + Num::int(40))) {
                commands.entity(e).insert(producer);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::num::Angle;

    /// es_barracks: one 12 m box (`HalfExtents` 6, `Offset` 0).
    fn barracks() -> [GridVolume; 1] {
        [GridVolume { half_extents: [6.0, 0.5, 6.0].into(), offset: Default::default() }]
    }
    /// es_supplycenter: `HalfExtents` (10, 0.5, 12) at `Offset` (0, 0.5, -2), game space; in Bevy
    /// space the offset's Z flips.
    fn supply() -> [GridVolume; 1] {
        [GridVolume { half_extents: [10.0, 0.5, 12.0].into(), offset: [0.0, 0.5, 2.0].into() }]
    }

    fn v(x: i32, y: i32) -> Vec2n {
        Vec2n::new(Num::int(x), Num::int(y))
    }

    fn on_grid(v: Num) -> bool {
        (v / CELL - (v / CELL).round()).abs() < Num::ratio(1, 10_000)
    }

    fn close(a: Vec2n, b: Vec2n) -> bool {
        a.distance(b) < Num::ratio(1, 10_000)
    }

    fn middle(cells: &[Vec2n]) -> Vec2n {
        cells.iter().copied().sum::<Vec2n>() / Num::from_int(cells.len() as i64)
    }

    #[test]
    fn a_site_snaps_so_its_cells_sit_on_the_build_grid() {
        // 3 cells across: the centre falls mid-cell, cell edges on multiples of 4 m.
        let at = snap_site(&barracks(), v(1, 1), 0);
        assert_eq!(at, v(2, 2));
        let cells = footprint_cells(&barracks(), at, 0);
        assert_eq!(cells.len(), 9);
        for c in &cells {
            assert!(on_grid(c.x - CELL / Num::TWO) && on_grid(c.y - CELL / Num::TWO), "cell {c:?} off the grid");
        }
        // 5 × 6 cells, off-centre: edges still on the grid at every quarter turn, and it stays
        // within a cell of the cursor.
        for turns in 0..4 {
            let cursor = v(13, -7);
            let at = snap_site(&supply(), cursor, turns);
            let cells = footprint_cells(&supply(), at, turns);
            assert_eq!(cells.len(), 30);
            for c in &cells {
                assert!(on_grid(c.x - CELL / Num::TWO) && on_grid(c.y - CELL / Num::TWO), "turn {turns}: cell {c:?} off the grid");
            }
            let centre = middle(&cells);
            assert!(centre.distance(cursor) <= CELL * Num::ratio(3, 4), "turn {turns}: footprint centred at {centre:?}, cursor at {cursor:?}");
        }
    }

    #[test]
    fn a_quarter_turn_swaps_the_footprints_sides() {
        let span = |cells: &[Vec2n]| {
            let (min, max) = cells.iter().fold((Vec2n::splat(Num::MAX), Vec2n::splat(Num::MIN)), |(lo, hi), c| (lo.min(*c), hi.max(*c)));
            max - min
        };
        // 5 cells along X and 6 along Z, then 6 along X and 5 along Z.
        assert_eq!(span(&footprint_cells(&supply(), Vec2n::ZERO, 0)), v(16, 20));
        assert_eq!(span(&footprint_cells(&supply(), Vec2n::ZERO, 1)), v(20, 16));
        // The offset box turns with the structure: its cells' middle moves off +Z onto the X axis.
        let middle = |turns| middle(&footprint_cells(&supply(), Vec2n::ZERO, turns));
        assert!(close(middle(0), v(0, 2)));
        assert!(close(middle(2), v(0, -2)));
        assert!(middle(1).y.abs() < Num::ratio(1, 10_000) && (middle(1).x.abs() - Num::TWO).abs() < Num::ratio(1, 10_000));
    }

    #[test]
    fn the_builder_works_from_the_nearest_edge_of_the_footprint() {
        let site = Footprint { center: Vec2n::ZERO, half_extents: v(10, 6), angle: Angle::ZERO };
        let three = Num::int(3);
        assert!(close(build_spot(&site, v(30, 2), three), v(13, 2)));
        assert!(close(build_spot(&site, v(-1, -40), three), v(-1, -9)));
        // Off a corner: out of the corner along the diagonal.
        let corner = build_spot(&site, v(20, 16), Num::TWO);
        assert!((corner - v(10, 6)).length() - Num::TWO < Num::ratio(1, 10_000) && corner.x > Num::int(10) && corner.y > Num::int(6));
        // Standing on the site: out through the nearest edge.
        assert!(close(build_spot(&site, v(8, 1), three), v(13, 1)));
        // On its middle line, the positive side's edge.
        assert!(close(build_spot(&site, v(0, 0), three), v(0, 9)));
        assert!(close(build_spot(&site, v(0, -1), three), v(0, -9)));
        // A turned site: the same in its own frame.
        let turned = Footprint { angle: Angle::wrap(Num::FRAC_PI_2), ..site };
        let spot = build_spot(&turned, v(0, 30), three);
        assert!(close(spot, v(0, 13)), "{spot:?}");
    }

    #[test]
    fn a_site_rises_tick_by_tick_over_its_build_time() {
        // 0.1 s is three ticks: a third of the way after each.
        let mut site = UnderConstruction::new(Num::ratio(1, 10), Num::int(20));
        assert!(!site.work());
        assert_eq!(site.progress, Num::ratio(1, 3));
        assert!(!site.work());
        assert!(site.work());
        assert_eq!(site.progress, Num::ONE);
        // Worked past its end it stays finished.
        assert!(site.work());
        assert_eq!(site.progress, Num::ONE);
    }
}

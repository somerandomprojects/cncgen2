//! Ground navigation, ported from C&C Generals' pathfinder (`Core/GameEngine/Source/GameLogic/AI/
//! AIPathfind.cpp` and `Pathfinder/`): a grid of classified cells with unit occupancy and goal
//! reservations, connectivity zones, a time-sliced A* with Generals' costs and tie-breaking, and
//! line-of-sight path optimisation.
//!
//! Everything works in Bevy-space metres on the XZ plane, in the simulation's fixed point: a 2D
//! point is `Vec2n::new(x, z)`, a cell `(x, y)` with `y` along Z. Search costs are integers, as in
//! Generals. All algorithms are deterministic (no hashing order or randomness), so they are safe to
//! run inside a lockstep simulation.

pub mod cell;
mod level;
mod path;
mod search;
pub mod zones;

pub use cell::{CellFlags, CellType, SURFACE_AIR, SURFACE_CLIFF, SURFACE_GROUND, SURFACE_RUBBLE, SURFACE_WATER, Surfaces};
pub use path::{Path, PathNode};
pub use search::{CELLS_PER_FRAME, Mover, UnitInfo, UnitTable};

use crate::num::{Angle, Num, Vec2n};
use cell::{CellList, Infos, surfaces_for};
use zones::{ZoneCell, ZoneManager};

/// Tunables for turning a level into a grid.
#[derive(Debug, Clone)]
pub struct NavSettings {
    /// Cell size, metres. See [`CELL_SIZE`].
    pub cell: Num,
    /// Ground steeper than this (rise over run) is a cliff. The heightfield is coarse (8–16 m
    /// samples), which flattens cliffs, so this is lower than a real vehicle limit.
    pub max_slope: Num,
    /// Props smaller than this horizontally (metres) never block.
    pub min_obstacle_extent: Num,
    /// Props lower than this (metres) never block.
    pub min_obstacle_height: Num,
    /// Extra area around start positions and landmarks that counts as playable.
    pub bounds_margin: Num,
}

/// Pathfind cell size, metres.
///
/// Generals sizes its cells (10 world units) so the smallest units, infantry about 6 across, fill
/// exactly one: `getRadiusAndCenter` rounds any unit between one and two cells wide up to two, so a
/// cell any smaller than an infantryman would double his footprint. Our infantry and light vehicles
/// are 4 m across (`EntityRadius` 2.0), so 4 m is the smallest cell that keeps them to one cell;
/// tanks and the heaviest vehicles (radius 3.5, 7 m across) then cover two by two, like Generals'
/// mid-size vehicles.
pub const CELL_SIZE: Num = Num::int(4);

impl Default for NavSettings {
    fn default() -> Self {
        NavSettings {
            cell: CELL_SIZE,
            max_slope: Num::ratio(45, 100),
            min_obstacle_extent: Num::int(3),
            min_obstacle_height: Num::ratio(12, 10),
            bounds_margin: Num::int(130),
        }
    }
}

/// Oriented rectangle on the ground.
#[derive(Debug, Clone, Copy)]
pub struct Footprint {
    pub center: Vec2n,
    pub half_extents: Vec2n,
    /// Rotation about +Y: local X maps to `(cos, -sin)` in (x, z).
    pub angle: Angle,
}

impl Footprint {
    fn corners(&self) -> [Vec2n; 4] {
        let (s, c) = self.angle.sin_cos();
        let (ax, az) = (Vec2n::new(c, -s), Vec2n::new(s, c));
        let (hx, hz) = (ax * self.half_extents.x, az * self.half_extents.y);
        [self.center - hx - hz, self.center + hx - hz, self.center + hx + hz, self.center - hx + hz]
    }
}

/// Identifies a unit to the pathfinder (`ObjectID`); `0` is no unit.
pub type UnitId = u64;
/// Identifies what made a cell an obstacle; `0` is none.
pub type ObstacleId = u64;
/// The map's own solid props.
pub const MAP_OBSTACLE: ObstacleId = u64::MAX;

/// How many cells a unit covers (`Pathfinder::getRadiusAndCenter`): `radius` cells either side of
/// its cell, and on a cell's centre (odd widths) or on a cell corner (even widths).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct CellRadius {
    pub radius: i32,
    pub center: bool,
}

impl CellRadius {
    /// Every footprint the grid knows, smallest first.
    pub const ALL: [CellRadius; 5] = [
        CellRadius { radius: 0, center: true },
        CellRadius { radius: 1, center: false },
        CellRadius { radius: 1, center: true },
        CellRadius { radius: 2, center: false },
        CellRadius { radius: 2, center: true },
    ];

    /// `getRadiusAndCenter` for a unit whose bounding circle has `bounding_radius`.
    pub fn of(bounding_radius: Num, cell: Num) -> CellRadius {
        const MAX_RADIUS: i32 = 2;
        let mut diameter = Num::TWO * bounding_radius;
        if diameter > cell && diameter < Num::TWO * cell {
            diameter = Num::TWO * cell;
        }
        // Clamped before the cast: a huge radius covers the most cells anyway.
        let mut radius = (diameter / cell + Num::ratio(3, 10)).floor_int().clamp(0, 2 * MAX_RADIUS as i64 + 1) as i32;
        if radius == 0 {
            radius += 1;
        }
        let mut center = radius & 1 == 1;
        radius /= 2;
        if radius > MAX_RADIUS {
            radius = MAX_RADIUS;
            center = true;
        }
        CellRadius { radius, center }
    }

    /// Index into [`CellRadius::ALL`].
    pub fn class(self) -> usize {
        (2 * self.radius + self.center as i32 - 1) as usize
    }

    /// Cells covered past the unit's cell on the high side (`numCellsAbove`).
    pub fn above(self) -> i32 {
        self.radius + self.center as i32
    }

    /// The cells covered by a unit in cell `c`.
    pub fn cells(self, (x, y): (i32, i32)) -> impl Iterator<Item = (i32, i32)> {
        let (lo, hi) = (-self.radius, self.above());
        (x + lo..x + hi).flat_map(move |i| (y + lo..y + hi).map(move |j| (i, j)))
    }
}

/// One footprint's view of the map: cells the footprint can't stand on count as obstacles, with
/// their own pinched cells and zones.
#[derive(Debug, Clone, Default)]
struct ClassMap {
    kind: Vec<CellType>,
    /// The obstacle that keeps the footprint out, when it is a single one; checked against the
    /// obstacle a unit ignores (its goal structure).
    blocker: Vec<ObstacleId>,
    pinched: Vec<bool>,
    zones: ZoneManager,
}

pub struct NavGrid {
    /// Bevy XZ of the min corner of cell (0, 0).
    pub origin: Vec2n,
    pub cell: Num,
    pub width: usize,
    pub height: usize,
    /// Terrain classification: clear or cliff.
    terrain: Vec<CellType>,
    /// Cells on the border of a cliff (`classifyMap`).
    cliff_border: Vec<bool>,
    /// What occupies each cell as an obstacle: a structure, or the map's props.
    obstacle: Vec<ObstacleId>,
    classes: Vec<ClassMap>,
    goal_unit: Vec<UnitId>,
    pos_unit: Vec<UnitId>,
    unit_cells: std::collections::BTreeMap<UnitId, UnitCells>,
    pub(crate) infos: Infos,
    pub(crate) open: CellList,
    pub(crate) closed: CellList,
    pub(crate) tunneling: bool,
    /// Cells the searches of this frame have touched (`m_cumulativeCellsAllocated`).
    pub cells_examined: u32,
    revision: u64,
}

/// Grid coordinates (column along X, row along Z).
pub type Cell = (usize, usize);

impl NavGrid {
    /// Grid from an explicit mask of the map's obstacles (row-major by Z, `width * height`).
    pub fn from_blocked(origin: Vec2n, cell: Num, width: usize, height: usize, blocked: Vec<bool>) -> NavGrid {
        assert_eq!(blocked.len(), width * height, "mask size must match grid");
        let mut grid = NavGrid::new(origin, cell, width, height, &vec![false; width * height]);
        for (o, b) in grid.obstacle.iter_mut().zip(blocked) {
            if b {
                *o = MAP_OBSTACLE;
            }
        }
        grid.recompute();
        grid
    }

    /// Grid from an explicit mask of steep ground, which `classifyMap` grows into cliffs.
    pub fn from_cliffs(origin: Vec2n, cell: Num, width: usize, height: usize, cliff: Vec<bool>) -> NavGrid {
        let mut grid = NavGrid::new(origin, cell, width, height, &cliff);
        grid.recompute();
        grid
    }

    /// `Pathfinder::classifyMap`: cliffs get a border of pinched cells.
    ///
    /// Generals first grows its cliffs by a cell, because `isCliffCell` only sees a cell's own
    /// corners. Our cliff mask comes from slopes measured across a heightfield sample (8–16 m), so
    /// it already spreads each cliff over two to four cells; growing it again would close passes
    /// the maps leave open.
    fn new(origin: Vec2n, cell: Num, width: usize, height: usize, cliff: &[bool]) -> NavGrid {
        assert_eq!(cliff.len(), width * height, "mask size must match grid");
        let n = width * height;
        let terrain: Vec<CellType> = cliff.iter().map(|&c| if c { CellType::Cliff } else { CellType::Clear }).collect();
        let around = |i: usize| {
            let (x, y) = ((i % width) as i64, (i / width) as i64);
            (-1..=1)
                .flat_map(move |dy| (-1..=1).map(move |dx| (x + dx, y + dy)))
                .filter(move |&(x, y)| x >= 0 && y >= 0 && x < width as i64 && y < height as i64)
                .map(move |(x, y)| y as usize * width + x as usize)
        };
        let mut cliff_border = vec![false; n];
        for i in 0..n {
            if terrain[i] == CellType::Cliff {
                for j in around(i) {
                    if terrain[j] == CellType::Clear {
                        cliff_border[j] = true;
                    }
                }
            }
        }
        NavGrid {
            origin,
            cell,
            width,
            height,
            terrain,
            cliff_border,
            obstacle: vec![0; n],
            classes: Vec::new(),
            goal_unit: vec![0; n],
            pos_unit: vec![0; n],
            unit_cells: Default::default(),
            infos: Infos::new(n),
            open: CellList::default(),
            closed: CellList::default(),
            tunneling: false,
            cells_examined: 0,
            revision: 0,
        }
    }

    /// Changes whenever obstacles change; paths planned against an older revision may be stale.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// The grid's min and max corners.
    pub fn bounds(&self) -> (Vec2n, Vec2n) {
        (self.origin, self.origin + Vec2n::new(Num::from_int(self.width as i64), Num::from_int(self.height as i64)) * self.cell)
    }

    /// Adds (or removes) a structure's footprint (`classifyObjectFootprint`): the cells its box
    /// covers, sampled every half cell as Generals does, become obstacles owned by `id`.
    pub fn set_obstacle(&mut self, id: ObstacleId, footprint: &Footprint, present: bool) {
        self.set_obstacles(&[(id, *footprint, present)]);
    }

    /// Adds (or removes) breakable props standing in the way, each with its id: like the map's own
    /// props, they block the cells whose middles they cover. Re-zones the map once.
    pub fn set_prop_obstacles(&mut self, changes: &[(ObstacleId, Footprint, bool)]) {
        if changes.is_empty() {
            return;
        }
        for (id, footprint, present) in changes {
            self.rasterize_prop(&footprint.corners(), *id, *present);
        }
        self.recompute();
    }

    /// [`NavGrid::set_obstacle`] for several at once, re-zoning the map once.
    pub fn set_obstacles(&mut self, changes: &[(ObstacleId, Footprint, bool)]) {
        if changes.is_empty() {
            return;
        }
        for (id, footprint, present) in changes {
            self.rasterize_polygon(&footprint.corners(), *id, *present);
        }
        self.recompute();
    }

    /// Marks the cells whose centres a map prop's ground outline (convex) covers; a sliver that
    /// covers no centre marks the cells along its length instead, so thin walls still block.
    ///
    /// Generals has no such props: its maps paint impassable ground, and only structures are
    /// obstacles. Our props are cut where they meet the ground, so a cell is blocked where its
    /// middle is solid, rather than wherever a rock's edge reaches into it.
    fn rasterize_prop(&mut self, outline: &[Vec2n], id: ObstacleId, insert: bool) {
        let (lo, hi) = bounds_of(outline);
        let (first, last) = ((lo - self.origin) / self.cell, (hi - self.origin) / self.cell);
        let at_least_0 = |v: i64| v.max(0) as usize;
        let (c0, r0) = (at_least_0(first.x.floor_int()), at_least_0(first.y.floor_int()));
        let (c1, r1) = (at_least_0(last.x.ceil_int()).min(self.width), at_least_0(last.y.ceil_int()).min(self.height));
        let mut any = false;
        for row in r0..r1 {
            for col in c0..c1 {
                if level::convex_contains(outline, self.cell_center((col, row))) {
                    let i = self.index((col, row));
                    self.mark(i, id, insert);
                    any = true;
                }
            }
        }
        if any {
            return;
        }
        // The two farthest-apart corners span the sliver.
        let mut spine = (lo, lo);
        for &a in outline {
            for &b in outline {
                if a.distance_squared(b) > spine.0.distance_squared(spine.1) {
                    spine = (a, b);
                }
            }
        }
        let steps = (spine.0.distance(spine.1) / (self.cell * Num::HALF)).ceil_int().max(0);
        for k in 0..=steps {
            if let Some(c) = self.cell_of(spine.0.lerp(spine.1, Num::from_int(k) / Num::from_int(steps.max(1)))) {
                let i = self.index(c);
                self.mark(i, id, insert);
            }
        }
    }

    /// Marks (or clears) the cells a structure's box covers. Like `internal_classifyObjectFootprint`
    /// it samples the shape every half cell, so cells it only partly covers count too.
    /// Makes cell `i` an obstacle of `id` (the first one to claim it keeps it), or clears it of `id`.
    fn mark(&mut self, i: usize, id: ObstacleId, insert: bool) {
        if insert {
            if self.obstacle[i] == 0 {
                self.obstacle[i] = id;
            }
        } else if self.obstacle[i] == id {
            self.obstacle[i] = 0;
        }
    }

    fn rasterize_polygon(&mut self, outline: &[Vec2n], id: ObstacleId, insert: bool) {
        let (lo, hi) = bounds_of(outline);
        let step = self.cell * Num::HALF;
        let mut samples: Vec<Vec2n> = Vec::new();
        let (nx, nz) = (((hi.x - lo.x) / step).ceil_int().max(0), ((hi.y - lo.y) / step).ceil_int().max(0));
        for iz in 0..=nz {
            for ix in 0..=nx {
                let p = Vec2n::new((lo.x + Num::from_int(ix) * step).min(hi.x), (lo.y + Num::from_int(iz) * step).min(hi.y));
                if level::convex_contains(outline, p) {
                    samples.push(p);
                }
            }
        }
        // The edges too, so thin walls between sample rows still mark their cells.
        for (a, b) in outline.iter().zip(outline.iter().cycle().skip(1)) {
            let k = (a.distance(*b) / step).ceil_int().max(1);
            samples.extend((0..=k).map(|i| a.lerp(*b, Num::from_int(i) / Num::from_int(k))));
        }
        for p in samples {
            let Some(c) = self.cell_of(p) else { continue };
            let i = self.index(c);
            if insert {
                if self.obstacle[i] == 0 {
                    self.obstacle[i] = id;
                }
            } else if self.obstacle[i] == id {
                self.obstacle[i] = 0;
            }
        }
    }

    /// The base cell type: terrain, or an obstacle on clear ground.
    fn base_kind(&self, i: usize) -> CellType {
        if self.obstacle[i] != 0 && self.terrain[i] == CellType::Clear { CellType::Obstacle } else { self.terrain[i] }
    }

    /// Rebuilds every footprint's cell map, pinched cells and zones.
    fn recompute(&mut self) {
        let (w, h) = (self.width, self.height);
        let n = w * h;
        let base: Vec<CellType> = (0..n).map(|i| self.base_kind(i)).collect();
        let mut classes = Vec::with_capacity(CellRadius::ALL.len());
        for r in CellRadius::ALL {
            let mut kind = base.clone();
            let mut blocker = self.obstacle.clone();
            if r.radius > 0 {
                for y in 0..h as i32 {
                    for x in 0..w as i32 {
                        let i = y as usize * w + x as usize;
                        if base[i] != CellType::Clear {
                            continue;
                        }
                        let mut by: Option<ObstacleId> = None;
                        for (cx, cy) in r.cells((x, y)) {
                            let blocked = match self.cell_index(cx, cy) {
                                None => Some(MAP_OBSTACLE),
                                Some(j) if base[j] == CellType::Clear => None,
                                Some(j) => Some(if self.obstacle[j] != 0 { self.obstacle[j] } else { MAP_OBSTACLE }),
                            };
                            if let Some(o) = blocked {
                                by = Some(match by {
                                    None => o,
                                    Some(p) if p == o => o,
                                    Some(_) => MAP_OBSTACLE,
                                });
                            }
                        }
                        if let Some(o) = by {
                            kind[i] = CellType::Obstacle;
                            blocker[i] = o;
                        }
                    }
                }
            }
            // `internal_classifyObjectFootprint`: clear cells hemmed in, or beside an obstacle,
            // are pinched; so is the border round a cliff.
            let mut pinched = self.cliff_border.clone();
            for y in 0..h as i32 {
                for x in 0..w as i32 {
                    let i = y as usize * w + x as usize;
                    if kind[i] != CellType::Clear {
                        pinched[i] = false;
                        continue;
                    }
                    let (mut total, mut orthogonal, mut beside_obstacle, mut hemmed) = (0, 0, false, false);
                    for dy in -1..=1 {
                        for dx in -1..=1 {
                            if dx == 0 && dy == 0 {
                                continue;
                            }
                            let Some(j) = self.cell_index(x + dx, y + dy) else { continue };
                            if kind[j] == CellType::Clear {
                                total += 1;
                                if dx == 0 || dy == 0 {
                                    orthogonal += 1;
                                }
                            } else {
                                hemmed = true;
                            }
                            if (dx == 0 || dy == 0) && kind[j] == CellType::Obstacle {
                                beside_obstacle = true;
                            }
                        }
                    }
                    if beside_obstacle || (hemmed && (orthogonal < 2 || total < 4)) {
                        pinched[i] = true;
                    }
                }
            }
            let zone_cells: Vec<ZoneCell> = kind.iter().map(|&k| ZoneCell { kind: k, fence: false }).collect();
            let zones = ZoneManager::calculate(&zone_cells, w, h);
            classes.push(ClassMap { kind, blocker, pinched, zones });
        }
        self.classes = classes;
        self.revision += 1;
    }

    pub fn cell_of(&self, p: Vec2n) -> Option<Cell> {
        let (x, y) = self.world_to_cell(p);
        (x >= 0 && y >= 0 && (x as usize) < self.width && (y as usize) < self.height).then_some((x as usize, y as usize))
    }

    /// `worldToCell`, unclipped.
    pub fn world_to_cell(&self, p: Vec2n) -> (i32, i32) {
        let rel = (p - self.origin) / self.cell;
        (cell_coord(rel.x.floor_int()), cell_coord(rel.y.floor_int()))
    }

    /// The cell a unit with footprint `r` at `p` occupies: the cell it is in when centred in cells,
    /// otherwise the cell whose low corner is nearest (`updatePos`).
    pub fn unit_cell(&self, p: Vec2n, r: CellRadius) -> (i32, i32) {
        let rel = (p - self.origin) / self.cell;
        let rel = if r.center { rel } else { rel + Vec2n::splat(Num::HALF) };
        (cell_coord(rel.x.floor_int()), cell_coord(rel.y.floor_int()))
    }

    /// `adjustCoordToCell`: where a unit with footprint `r` stands in cell `c`.
    pub fn cell_position(&self, (x, y): (i32, i32), r: CellRadius) -> Vec2n {
        let k = if r.center { Num::HALF } else { Num::ratio(1, 20) };
        self.origin + Vec2n::new(Num::from_int(x as i64) + k, Num::from_int(y as i64) + k) * self.cell
    }

    pub fn cell_center(&self, (col, row): Cell) -> Vec2n {
        self.cell_position((col as i32, row as i32), CellRadius::ALL[0])
    }

    pub(crate) fn cell_index(&self, x: i32, y: i32) -> Option<usize> {
        (x >= 0 && y >= 0 && (x as usize) < self.width && (y as usize) < self.height).then(|| y as usize * self.width + x as usize)
    }

    fn index(&self, (col, row): Cell) -> usize {
        row * self.width + col
    }

    /// Blocked to ground units by terrain, a prop or a structure.
    pub fn is_blocked(&self, cell: Cell) -> bool {
        self.base_kind(self.index(cell)) != CellType::Clear
    }

    /// The cell type a unit of footprint `r` sees.
    pub fn kind(&self, r: CellRadius, i: usize) -> CellType {
        self.classes[r.class()].kind[i]
    }

    pub fn pinched(&self, r: CellRadius, i: usize) -> bool {
        self.classes[r.class()].pinched[i]
    }

    pub(crate) fn blocker(&self, r: CellRadius, i: usize) -> ObstacleId {
        self.classes[r.class()].blocker[i]
    }

    pub(crate) fn zones(&self, r: CellRadius) -> &ZoneManager {
        &self.classes[r.class()].zones
    }

    pub(crate) fn zones_mut(&mut self, r: CellRadius) -> &mut ZoneManager {
        &mut self.classes[r.class()].zones
    }

    /// Whether a unit of `radius` can stand at `p` with its footprint on open ground (false
    /// outside the grid).
    pub fn passable_at(&self, p: Vec2n, radius: Num) -> bool {
        let r = CellRadius::of(radius, self.cell);
        let (x, y) = self.unit_cell(p, r);
        self.cell_index(x, y).is_some_and(|i| surfaces_for(self.kind(r, i)) & SURFACE_GROUND != 0)
    }

    /// The ground of the cell under `p` and the obstacle on it (`0` for none, [`MAP_OBSTACLE`] for
    /// the map's own props); `None` outside the grid.
    pub fn ground_at(&self, p: Vec2n) -> Option<(CellType, ObstacleId)> {
        let (x, y) = self.world_to_cell(p);
        self.cell_index(x, y).map(|i| (self.terrain[i], self.obstacle[i]))
    }

    /// Whether ground units can stand on the cell under `p` at all.
    pub fn standable(&self, p: Vec2n, radius: Num) -> bool {
        self.passable_at(p, radius)
    }

    /// What units are in or bound for a cell.
    pub fn flags(&self, i: usize) -> CellFlags {
        match (self.goal_unit[i], self.pos_unit[i]) {
            (0, 0) => CellFlags::NoUnits,
            (_, 0) => CellFlags::UnitGoal,
            (0, _) => CellFlags::UnitPresentMoving,
            (g, p) if g == p => CellFlags::UnitPresentFixed,
            _ => CellFlags::UnitGoalOtherMoving,
        }
    }

    pub fn goal_unit(&self, i: usize) -> UnitId {
        self.goal_unit[i]
    }

    pub fn pos_unit(&self, i: usize) -> UnitId {
        self.pos_unit[i]
    }

    /// `PathfindCell::setPosUnit`: a cell a unit stands on as its goal isn't taken over.
    fn set_pos_unit(&mut self, i: usize, unit: UnitId) {
        if unit != 0 && self.goal_unit[i] != 0 && self.goal_unit[i] == self.pos_unit[i] {
            return;
        }
        self.pos_unit[i] = unit;
    }

    /// `Pathfinder::updateGoal`: reserves the cells a unit with footprint `r` will stand on at
    /// `goal`, releasing its previous ones.
    pub fn update_goal(&mut self, unit: UnitId, r: CellRadius, goal: Vec2n) {
        let new = self.unit_cell(goal, r);
        let cells = self.unit_cells.entry(unit).or_default();
        if cells.goal == Some(new) && cells.radius == r {
            return;
        }
        self.remove_goal(unit);
        let cells = self.unit_cells.entry(unit).or_default();
        cells.goal = Some(new);
        cells.goal_radius = r;
        for (x, y) in r.cells(new) {
            if let Some(i) = self.cell_index(x, y) {
                self.goal_unit[i] = unit;
            }
        }
    }

    /// `Pathfinder::removeGoal`.
    pub fn remove_goal(&mut self, unit: UnitId) {
        let Some(cells) = self.unit_cells.get_mut(&unit) else { return };
        let Some(old) = cells.goal.take() else { return };
        // Generals clears a footprint at least three cells wide.
        let r = cells.goal_radius;
        let r = if r.radius == 0 { CellRadius { radius: 1, center: r.center } } else { r };
        for (x, y) in r.cells(old) {
            if let Some(i) = self.cell_index(x, y)
                && self.goal_unit[i] == unit
            {
                self.goal_unit[i] = 0;
            }
        }
    }

    /// The cell a unit has reserved as its goal.
    pub fn goal_cell(&self, unit: UnitId) -> Option<(i32, i32)> {
        self.unit_cells.get(&unit).and_then(|c| c.goal)
    }

    /// `Pathfinder::goalPosition`: where the unit's reserved goal cell puts it.
    pub fn goal_position(&self, unit: UnitId) -> Option<Vec2n> {
        let c = self.unit_cells.get(&unit)?;
        Some(self.cell_position(c.goal?, c.goal_radius))
    }

    /// `Pathfinder::updatePos`: moves a unit's occupancy to the cells under `pos`.
    pub fn update_pos(&mut self, unit: UnitId, r: CellRadius, pos: Vec2n) {
        let new = self.unit_cell(pos, r);
        let cells = self.unit_cells.entry(unit).or_default();
        if cells.pos == Some(new) && cells.radius == r {
            return;
        }
        self.remove_pos(unit);
        let cells = self.unit_cells.entry(unit).or_default();
        cells.pos = Some(new);
        cells.radius = r;
        for (x, y) in r.cells(new) {
            if let Some(i) = self.cell_index(x, y) {
                self.set_pos_unit(i, unit);
            }
        }
    }

    /// `Pathfinder::removePos`.
    pub fn remove_pos(&mut self, unit: UnitId) {
        let Some(cells) = self.unit_cells.get_mut(&unit) else { return };
        let Some(old) = cells.pos.take() else { return };
        let r = cells.radius;
        for (x, y) in r.cells(old) {
            if let Some(i) = self.cell_index(x, y)
                && self.pos_unit[i] == unit
            {
                self.set_pos_unit(i, 0);
            }
        }
    }

    /// `Pathfinder::removeUnitFromPathfindMap`.
    pub fn remove_unit(&mut self, unit: UnitId) {
        self.remove_pos(unit);
        self.remove_goal(unit);
        self.unit_cells.remove(&unit);
    }

    /// Every unit with cells on the grid.
    pub fn units(&self) -> impl Iterator<Item = UnitId> + '_ {
        self.unit_cells.keys().copied()
    }
}

/// The corners of the box round `points`.
fn bounds_of(points: &[Vec2n]) -> (Vec2n, Vec2n) {
    points.iter().fold((Vec2n::splat(Num::MAX), Vec2n::splat(Num::MIN)), |(lo, hi), &p| (lo.min(p), hi.max(p)))
}

/// A cell coordinate, saturated: points far off the grid stay off it.
fn cell_coord(v: i64) -> i32 {
    v.clamp(i32::MIN as i64, i32::MAX as i64) as i32
}

/// A unit's cells on the grid: where it stands and where it is going.
#[derive(Debug, Clone, Copy)]
struct UnitCells {
    pos: Option<(i32, i32)>,
    radius: CellRadius,
    goal: Option<(i32, i32)>,
    goal_radius: CellRadius,
}

impl Default for UnitCells {
    fn default() -> Self {
        UnitCells { pos: None, radius: CellRadius::ALL[0], goal: None, goal_radius: CellRadius::ALL[0] }
    }
}

#[cfg(test)]
mod tests;

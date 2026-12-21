//! The searches, ported from Generals' `Pathfinder` (`Core/GameEngine/Source/GameLogic/AI/
//! AIPathfind.cpp`): `findPath`, `findClosestPath`, `getMoveAwayFromPath`, the hierarchical
//! block search that guides them, destination adjustment, occupancy checks, and line-of-sight path
//! optimisation (`Path::optimize`, `Path::computePointOnPath`).
//!
//! Distances Generals keeps in world units are converted through its cell size: one of its cells is
//! 10 units, one of ours is `cell` metres. Comparisons Generals makes in cells or cost units are
//! integer here.

use super::cell::{COST_DIAGONAL, COST_ORTHOGONAL, NONE, cost_so_far, octile_distance, surfaces_for};
use super::zones::{UNINITIALIZED_ZONE, ZONE_BLOCK_SIZE};
use super::{CellFlags, CellRadius, CellType, NavGrid, ObstacleId, Path, SURFACE_GROUND, Surfaces, UnitId, cell_coord};
use crate::lookup::LookupMap;
use crate::num::{Num, Vec2n};

/// Cells a search may look at before giving up on the rest of the frame (`PATHFIND_CELLS_PER_FRAME`).
pub const CELLS_PER_FRAME: u32 = 5000;
/// `MAX_CELL_COUNT` for `checkPathCost`.
const MAX_CELL_COUNT: usize = 500;
/// `MAX_ADJUSTMENT_CELL_COUNT`: cells the destination spiral tries.
const MAX_ADJUSTMENT_CELL_COUNT: i32 = 400;

/// What the pathfinder knows about another unit (from its `Object` and `AIUpdateInterface`).
#[derive(Debug, Clone, Copy, Default)]
pub struct UnitInfo {
    pub team: u8,
    pub infantry: bool,
    /// Has somewhere to go (`AIUpdateInterface::isMoving`).
    pub moving: bool,
    /// Fighting (`isAttacking`): not to be moved out of the way.
    pub attacking: bool,
    /// Doing something it mustn't be moved from (`isBusy`, `OBJECT_STATUS_IS_USING_ABILITY`).
    pub busy: bool,
    /// `getCrushableLevel`; `None` for units nothing crushes.
    pub crushable: Option<u8>,
}

/// The units and structures the pathfinder may meet, by id.
#[derive(Debug, Default, Clone)]
pub struct UnitTable {
    units: LookupMap<UnitId, UnitInfo>,
    structures: LookupMap<ObstacleId, u8>,
}

impl UnitTable {
    pub fn insert(&mut self, id: UnitId, info: UnitInfo) {
        self.units.insert(id, info);
    }

    pub fn insert_structure(&mut self, id: ObstacleId, team: u8) {
        self.structures.insert(id, team);
    }

    pub fn get(&self, id: UnitId) -> Option<&UnitInfo> {
        self.units.get(&id)
    }
}

/// The unit a search is for, with its locomotor set.
#[derive(Debug, Clone, Copy)]
pub struct Mover {
    pub id: UnitId,
    pub radius: CellRadius,
    /// `LocomotorSet::getValidSurfaces`.
    pub surfaces: Surfaces,
    /// `getCrusherLevel`.
    pub crusher: u8,
    /// Teams this unit counts as allies, its own included (a bit per team).
    pub allies: u32,
    pub infantry: bool,
    /// Construction units drive into friendly structures' cells (`KINDOF_DOZER`).
    pub dozer: bool,
    pub harvester: bool,
    /// The object it is heading into or onto, whose cells don't block it (`getIgnoredObstacleID`).
    pub ignore: u64,
    /// Doesn't mind friendly units in the way (`canPathThroughUnits`).
    pub through_units: bool,
}

impl Mover {
    /// A ground unit of `radius` metres with nothing special about it.
    pub fn ground(id: UnitId, radius: CellRadius) -> Mover {
        Mover {
            id,
            radius,
            surfaces: SURFACE_GROUND,
            crusher: 0,
            allies: 0,
            infantry: false,
            dozer: false,
            harvester: false,
            ignore: 0,
            through_units: false,
        }
    }

    fn allied(&self, team: u8) -> bool {
        self.allies & (1 << team) != 0
    }

    /// `Object::canCrushOrSquish`.
    fn can_crush(&self, other: &UnitInfo) -> bool {
        !self.allied(other.team) && self.crusher > 0 && other.crushable.is_some_and(|c| self.crusher > c)
    }
}

/// What `checkForMovement` found in a footprint (`TCheckMovementInfo`).
#[derive(Debug, Clone, Copy, Default)]
struct MoveInfo {
    ally_fixed_count: u32,
    ally_moving: bool,
    ally_goal: bool,
    enemy_fixed: bool,
}

/// The cells of a Bresenham line from `start` to `end`, each a step (never diagonal) from the
/// last (`iterateCellsAlongLine`).
pub(crate) fn line_cells(start: (i32, i32), end: (i32, i32)) -> Vec<(i32, i32)> {
    let (dx, dy) = ((end.0 - start.0).abs(), (end.1 - start.1).abs());
    let (mut x, mut y) = start;
    let sx = if end.0 >= start.0 { 1 } else { -1 };
    let sy = if end.1 >= start.1 { 1 } else { -1 };
    let (mut xinc1, mut xinc2, mut yinc1, mut yinc2) = (sx, sx, sy, sy);
    let (den, mut num, numadd, numpixels);
    if dx >= dy {
        xinc1 = 0;
        yinc2 = 0;
        den = dx;
        num = dx / 2;
        numadd = dy;
        numpixels = dx;
    } else {
        xinc2 = 0;
        yinc1 = 0;
        den = dy;
        num = dy / 2;
        numadd = dx;
        numpixels = dy;
    }
    let mut out = Vec::with_capacity(numpixels as usize * 2 + 1);
    for _ in 0..=numpixels {
        out.push((x, y));
        num += numadd;
        if num >= den {
            num -= den;
            x += xinc1;
            y += yinc1;
            out.push((x, y));
        }
        x += xinc2;
        y += yinc2;
    }
    out
}

/// Neighbour steps in Generals' order: the four sides, then the diagonals.
const DELTA: [(i32, i32); 8] = [(1, 0), (0, 1), (-1, 0), (0, -1), (1, 1), (-1, 1), (-1, -1), (1, -1)];
/// The sides either side of each diagonal.
const ADJACENT: [usize; 5] = [0, 1, 2, 3, 0];

impl NavGrid {
    fn xy(&self, i: u32) -> (i32, i32) {
        ((i as usize % self.width) as i32, (i as usize / self.width) as i32)
    }

    /// `p` moved half a cell up both axes for a footprint that stands on a cell corner, so the cell
    /// it falls in is the one whose low corner is nearest.
    fn corner_adjusted(&self, p: Vec2n, r: CellRadius) -> Vec2n {
        if r.center { p } else { p + Vec2n::splat(self.cell * Num::HALF) }
    }

    /// The cell `p` falls in, clamped onto the grid (`getClippedCell`).
    fn clipped_cell(&self, p: Vec2n) -> u32 {
        let (x, y) = self.world_to_cell(p);
        let x = x.clamp(0, self.width as i32 - 1);
        let y = y.clamp(0, self.height as i32 - 1);
        (y as usize * self.width + x as usize) as u32
    }

    /// `PathfindCell::isObstaclePresent` for the obstacle a unit ignores.
    fn ignored_obstacle(&self, m: &Mover, i: usize) -> bool {
        m.ignore != 0 && self.kind(m.radius, i) == CellType::Obstacle && self.blocker(m.radius, i) == m.ignore
    }

    /// `Pathfinder::validMovementPosition`: the locomotor can be on this cell.
    pub fn valid_movement_position(&self, m: &Mover, i: usize) -> bool {
        if self.ignored_obstacle(m, i) {
            return true;
        }
        surfaces_for(self.kind(m.radius, i)) & m.surfaces != 0
    }

    /// `Pathfinder::checkDestination`: a unit (or, with no unit, anything) can stop with its
    /// footprint on cell `c`: no obstacle, and no ally's goal or fixed unit there.
    pub fn check_destination(&self, m: Option<&Mover>, units: &UnitTable, c: (i32, i32), r: CellRadius) -> bool {
        let (id, ignore, surfaces) = m.map_or((0, 0, SURFACE_GROUND), |m| (m.id, m.ignore, m.surfaces));
        for (x, y) in r.cells(c) {
            let Some(i) = self.cell_index(x, y) else { return false };
            let kind = self.base_kind(i);
            if kind == CellType::Obstacle {
                if ignore != 0 && self.obstacle[i] == ignore {
                    continue;
                }
                return false;
            }
            // Our footprints are checked against the terrain too: no part of a unit on a cliff.
            if surfaces_for(kind) & surfaces == 0 {
                return false;
            }
            let flags = self.flags(i);
            if flags == CellFlags::NoUnits {
                continue;
            }
            let goal = self.goal_unit(i);
            if goal == id || (ignore != 0 && goal == ignore) || goal == 0 {
                continue;
            }
            let Some(m) = m else { return false };
            let Some(unit) = units.get(goal) else { continue };
            if m.allied(unit.team) {
                return false;
            }
            if flags == CellFlags::UnitPresentFixed && !m.can_crush(unit) {
                return false;
            }
        }
        true
    }

    /// `Pathfinder::checkForMovement`: the units in the footprint at `c`. `None` off the map.
    fn check_for_movement(&self, m: &Mover, units: &UnitTable, c: (i32, i32), consider_transient: bool) -> Option<MoveInfo> {
        let mut info = MoveInfo::default();
        let mut allies: Vec<UnitId> = Vec::with_capacity(5);
        for (x, y) in m.radius.cells(c) {
            let i = self.cell_index(x, y)?;
            let flags = self.flags(i);
            match flags {
                CellFlags::UnitGoal | CellFlags::UnitGoalOtherMoving => info.ally_goal = true,
                CellFlags::NoUnits => continue,
                _ => {}
            }
            let pos = self.pos_unit(i);
            if pos == m.id || (m.ignore != 0 && pos == m.ignore) {
                continue;
            }
            let mut check = false;
            let mut unit = None;
            if matches!(flags, CellFlags::UnitPresentMoving | CellFlags::UnitGoalOtherMoving) {
                unit = units.get(pos);
                if unit.is_some_and(|u| m.allied(u.team)) {
                    info.ally_moving = true;
                }
                check = consider_transient;
            }
            if flags == CellFlags::UnitPresentFixed {
                check = true;
                unit = units.get(pos);
            }
            let Some(unit) = unit.filter(|_| check) else { continue };
            // `INFANTRY_MOVES_THROUGH_INFANTRY`: soldiers don't block soldiers.
            if m.infantry && unit.infantry {
                continue;
            }
            if m.allied(unit.team) {
                if !allies.contains(&pos) {
                    info.ally_fixed_count += 1;
                    if allies.len() < 5 {
                        allies.push(pos);
                    }
                }
            } else if !m.can_crush(unit) {
                info.enemy_fixed = true;
            }
        }
        Some(info)
    }

    /// `examineCellsCallback`: cells on the straight line from a searched cell to the goal go on the
    /// open list at half a step's cost each, so open ground is crossed in one go.
    fn examine_line(&mut self, m: &Mover, units: &UnitTable, parent: u32, goal: u32) {
        let cells = line_cells(self.xy(parent), self.xy(goal));
        let mut from: Option<u32> = None;
        for (x, y) in cells {
            let Some(to) = self.cell_index(x, y) else { return };
            let to = to as u32;
            let Some(f) = from else {
                from = Some(to);
                continue;
            };
            from = Some(to);
            let i = to as usize;
            if !self.valid_movement_position(m, i) || !self.zones(m.radius).is_passable(x as usize, y as usize) || self.pinched(m.radius, i) {
                return;
            }
            let Some(info) = self.check_for_movement(m, units, (x, y), false) else { return };
            if info.enemy_fixed || info.ally_fixed_count > 0 {
                return;
            }
            if self.kind(m.radius, i) == CellType::Cliff {
                return;
            }
            self.infos.allocate(to);
            self.infos.get_mut(to).blocked_by_ally = false;
            let cost = self.infos.get(f).cost_so_far + COST_ORTHOGONAL / 2;
            if (self.infos.is_open(to) || self.infos.is_closed(to)) && self.infos.get(to).cost_so_far <= cost {
                continue;
            }
            let remaining = octile_distance((x, y), self.xy(goal));
            let info = self.infos.get_mut(to);
            info.cost_so_far = cost;
            info.parent = f;
            info.total_cost = cost + remaining;
            if self.infos.is_closed(to) {
                self.infos.remove_from_closed_list(&mut self.closed, to);
            }
            if self.infos.is_open(to) {
                self.infos.remove_from_open_list(&mut self.open, to);
            }
            self.infos.put_on_sorted_open_list(&mut self.open, to);
        }
    }

    /// `Pathfinder::examineNeighboringCells`: puts the cell's neighbours on the open list with
    /// Generals' costs: turns, pinched cells, friends in the way, blocks off the coarse path.
    fn examine_neighbors(&mut self, m: &Mover, units: &UnitTable, parent: u32, goal: Option<u32>, start: (i32, i32)) -> usize {
        if let Some(goal) = goal
            && !self.tunneling
        {
            self.examine_line(m, units, parent, goal);
        }
        let mut count = 0;
        let mut flags = [false; 8];
        let p = self.xy(parent);
        for k in 0..8 {
            if k >= 4 && !flags[ADJACENT[k - 4]] && !flags[ADJACENT[k - 3]] {
                continue;
            }
            let (x, y) = (p.0 + DELTA[k].0, p.1 + DELTA[k].1);
            let Some(i) = self.cell_index(x, y) else { continue };
            let cell = i as u32;
            if self.infos.is_open(cell) || self.infos.is_closed(cell) {
                continue;
            }
            let mut valid = self.valid_movement_position(m, i);
            let mut dozer_hack = false;
            if !valid && m.dozer && self.kind(m.radius, i) == CellType::Obstacle {
                let owner = self.blocker(m.radius, i);
                if units.structures.get(&owner).is_some_and(|&team| m.allied(team)) {
                    valid = true;
                    dozer_hack = true;
                }
            }
            if !valid && !self.tunneling {
                continue;
            }
            if !dozer_hack {
                flags[k] = true;
            }
            let moving = self.check_for_movement(m, units, (x, y), false);
            let info = match moving {
                Some(info) if !info.enemy_fixed => info,
                _ => {
                    if !self.tunneling {
                        continue;
                    }
                    valid = false;
                    moving.unwrap_or_default()
                }
            };
            let pinched = self.pinched(m.radius, i);
            if valid && !pinched {
                self.tunneling = false;
            }
            if self.infos.allocate(cell) {
                count += 1;
            }
            let grandparent = self.infos.parent(parent).map(|g| self.xy(g));
            let mut cost = cost_so_far((x, y), p, self.infos.get(parent).cost_so_far, grandparent, pinched);
            let (dx, dy) = ((x - start.0).abs(), (y - start.1).abs());
            if info.ally_moving && dx < 10 && dy < 10 {
                cost += 3 * COST_DIAGONAL;
            }
            let kind = self.kind(m.radius, i);
            if kind == CellType::Cliff && !pinched {
                cost += 7 * COST_DIAGONAL;
            } else if pinched {
                cost += COST_ORTHOGONAL;
            }
            let mut blocked_by_ally = false;
            if info.ally_fixed_count > 0 {
                cost += 3 * COST_DIAGONAL;
                blocked_by_ally = !m.through_units;
            }
            let mut remaining = goal.map_or(0, |g| octile_distance((x, y), self.xy(g)));
            if !self.zones(m.radius).is_passable(x as usize, y as usize) {
                cost += 100 * COST_ORTHOGONAL;
            }
            if kind == CellType::Obstacle {
                cost += 100 * COST_ORTHOGONAL;
            }
            if self.tunneling {
                if !self.valid_movement_position(m, i) {
                    cost += 10 * COST_ORTHOGONAL;
                }
                remaining = 0;
            }
            let entry = self.infos.get_mut(cell);
            entry.blocked_by_ally = blocked_by_ally;
            entry.cost_so_far = cost;
            entry.parent = parent;
            entry.total_cost = cost + remaining;
            self.infos.put_on_sorted_open_list(&mut self.open, cell);
        }
        count
    }

    fn start_search(&mut self, start: u32, goal: Option<u32>) {
        self.infos.reset();
        let total = goal.map_or(0, |g| octile_distance(self.xy(start), self.xy(g)));
        self.infos.start(start, total);
        self.open = Default::default();
        self.closed = Default::default();
        self.infos.put_on_sorted_open_list(&mut self.open, start);
    }

    fn pop_open(&mut self) -> Option<u32> {
        let head = self.open.head;
        if head == NONE {
            return None;
        }
        self.infos.remove_from_open_list(&mut self.open, head);
        Some(head)
    }

    fn close(&mut self, cell: u32) {
        self.infos.put_on_closed_list(&mut self.closed, cell);
    }

    /// Ends a search, counting the cells it touched against the frame's budget.
    fn finish_search(&mut self) {
        self.cells_examined += self.infos.take_allocated();
        self.infos.reset();
    }

    /// `Pathfinder::clientSafeQuickDoesPathExist`: the terrain joins `from` and `to` for this
    /// locomotor, units aside.
    pub fn quick_does_path_exist(&self, m: &Mover, from: Vec2n, to: Vec2n) -> bool {
        let r = m.radius;
        if self.cell_of(to).is_none() {
            return false;
        }
        let goal = self.clipped_cell(to) as usize;
        let start = self.clipped_cell(from) as usize;
        if !self.valid_movement_position(&Mover { crusher: 0, ..*m }, goal) {
            return false;
        }
        if self.kind(r, goal) == CellType::Cliff {
            return false;
        }
        let zones = self.zones(r);
        let mut z1 = zones.effective_zone(m.surfaces, false, zones.zone[start]);
        let mut z2 = zones.effective_zone(m.surfaces, false, zones.zone[goal]);
        let terrain = self.kind(r, start) == CellType::Obstacle || self.kind(r, goal) == CellType::Obstacle;
        if self.kind(r, start) == CellType::Obstacle && z1 == UNINITIALIZED_ZONE {
            return true;
        }
        if terrain {
            let tz = |z: u32| zones.effective_terrain_zone(zones.effective_zone(m.surfaces, false, zones.effective_terrain_zone(z)));
            z1 = tz(zones.zone[start]);
            z2 = tz(zones.zone[goal]);
        }
        z1 == z2
    }

    /// `Pathfinder::findPath`: a path to exactly `to`, or `None` (the goal is taken, blocked or
    /// unreachable).
    pub fn find_path(&mut self, m: &Mover, units: &UnitTable, from: Vec2n, to: Vec2n) -> Option<Path> {
        if !self.quick_does_path_exist(m, from, to) {
            return None;
        }
        self.zones_mut(m.radius).clear_passable_flags();
        if !self.hierarchical_path(m, from, to, false) {
            self.zones_mut(m.radius).set_all_passable();
        }
        self.internal_find_path(m, units, from, to)
    }

    /// `Pathfinder::internalFindPath`.
    fn internal_find_path(&mut self, m: &Mover, units: &UnitTable, from: Vec2n, to: Vec2n) -> Option<Path> {
        let r = m.radius;
        let adjust_to = self.corner_adjusted(to, r);
        self.tunneling = false;
        let goal_xy = self.world_to_cell(adjust_to);
        let goal = self.cell_index(goal_xy.0, goal_xy.1)? as u32;
        if !self.check_destination(Some(m), units, goal_xy, r) {
            return None;
        }
        let start = self.clipped_cell(from);
        let start_xy = self.xy(start);
        self.tunneling = self.kind(r, start as usize) == CellType::Obstacle;
        let zones = self.zones(r);
        let crusher = m.crusher > 0;
        let mut z1 = zones.effective_zone(m.surfaces, crusher, zones.zone[start as usize]);
        let mut z2 = zones.effective_zone(m.surfaces, crusher, zones.zone[goal as usize]);
        if self.ignored_obstacle(m, goal as usize) || self.tunneling {
            z2 = zones.effective_zone(m.surfaces, crusher, zones.effective_terrain_zone(z2));
            z1 = zones.effective_zone(m.surfaces, crusher, zones.effective_terrain_zone(z1));
        }
        if z1 != z2 {
            return None;
        }
        if !self.valid_movement_position(m, goal as usize) {
            self.tunneling = false;
            return None;
        }
        if !self.valid_movement_position(m, start as usize) {
            self.tunneling = true;
        }
        self.start_search(start, Some(goal));
        while let Some(parent) = self.pop_open() {
            if parent == goal {
                self.tunneling = false;
                let path = self.build_actual_path(m, units, from, goal, false);
                self.finish_search();
                return Some(path);
            }
            self.close(parent);
            self.examine_neighbors(m, units, parent, Some(goal), start_xy);
        }
        self.tunneling = false;
        self.finish_search();
        None
    }

    /// `Pathfinder::findClosestPath`: a path to the goal if it can stop there, else to the cell
    /// it can reach and stop on that is closest to it. Returns the path and where it ends.
    pub fn find_closest_path(
        &mut self,
        m: &Mover,
        units: &UnitTable,
        from: Vec2n,
        to: Vec2n,
        blocked: bool,
        cost_multiplier: Num,
    ) -> Option<(Path, Vec2n)> {
        let r = m.radius;
        self.tunneling = false;
        let adjust_to = self.corner_adjusted(to, r);
        let goal = self.clipped_cell(adjust_to);
        let goal_xy = self.xy(goal);
        let goal_on_obstacle = self.ignored_obstacle(m, goal as usize);
        let start = self.clipped_cell(from);
        let start_xy = self.world_to_cell(from);
        if !self.valid_movement_position(m, start as usize) {
            self.tunneling = true;
        }
        match self.check_for_movement(m, units, start_xy, blocked) {
            Some(info) if !info.enemy_fixed => {}
            _ => self.tunneling = true,
        }
        let mut got_hierarchical = false;
        if self.tunneling {
            self.zones_mut(r).set_all_passable();
        } else {
            self.zones_mut(r).clear_passable_flags();
            got_hierarchical = self.hierarchical_path(m, from, to, true);
            if !got_hierarchical {
                self.zones_mut(r).set_all_passable();
            }
        }
        let started_stuck = self.tunneling;
        self.start_search(start, Some(goal));
        let mut closest: Option<u32> = None;
        let mut closest_dist = Num::MAX;
        let mut closest_screen = i64::MAX;
        let mut count = 0;
        let mut found_goal = false;
        while let Some(parent) = self.pop_open() {
            if parent == goal {
                let stoppable = self.check_destination(Some(m), units, goal_xy, r);
                if goal_on_obstacle || closest.is_none() || m.through_units || stoppable {
                    self.tunneling = false;
                    let path = self.build_actual_path(m, units, from, goal, blocked);
                    self.finish_search();
                    let end = path.last().unwrap_or(to);
                    return Some((path, end));
                }
                // The goal is taken: keep looking for a closer cell to stop on.
                found_goal = true;
                continue;
            }
            self.close(parent);
            let p = self.xy(parent);
            if !self.tunneling && self.check_destination(Some(m), units, p, r) && (!started_stuck || self.valid_movement_position(m, parent as usize))
            {
                let d = cells_apart_squared(goal_xy, p);
                closest_screen = closest_screen.min(d);
                let d = closest_path_distance(d, self.infos.get(parent).cost_so_far, cost_multiplier);
                if d < closest_dist {
                    closest = Some(parent);
                    closest_dist = d;
                }
            }
            // More than twice as far as the closest place found: don't go on from here. (Generals
            // compares squared cells with 10*10 cell sizes, 1000 of its units, as written.)
            if cells_apart_squared(goal_xy, p) > closest_screen.saturating_mul(4) && (!got_hierarchical || count > 2000 || closest_screen < 1000) {
                continue;
            }
            if !found_goal {
                count += self.examine_neighbors(m, units, parent, Some(goal), start_xy);
            }
        }
        let result = closest.map(|c| {
            self.tunneling = false;
            let path = self.build_actual_path(m, units, from, c, blocked);
            let end = path.last().unwrap_or(to);
            (path, end)
        });
        self.tunneling = false;
        self.finish_search();
        result
    }

    /// `Pathfinder::getMoveAwayFromPath`: the nearest place, at least a cell away, where this unit
    /// is clear of `avoid` (and `avoid2`) by both units' widths, for a unit `other_radius` cells
    /// across.
    pub fn move_away_from_path(
        &mut self,
        m: &Mover,
        units: &UnitTable,
        from: Vec2n,
        other: CellRadius,
        avoid: &Path,
        avoid2: Option<&Path>,
    ) -> Option<Path> {
        let r = m.radius;
        self.zones_mut(r).set_all_passable();
        let start_xy = self.world_to_cell(self.corner_adjusted(from, r));
        let start = self.clipped_cell(from);
        self.tunneling = !self.valid_movement_position(m, start as usize);
        match self.check_for_movement(m, units, start_xy, false) {
            Some(info) if !info.enemy_fixed => {}
            _ => self.tunneling = true,
        }
        self.start_search(start, None);
        let cell = self.cell;
        let mut half = Num::from_int(r.radius as i64) * cell - cell / Num::int(4);
        if r.center {
            half += cell * Num::HALF;
        }
        half += Num::from_int(other.radius as i64) * cell;
        if other.center {
            half += cell * Num::HALF;
        }
        let half = Vec2n::splat(half);
        while let Some(parent) = self.pop_open() {
            let p = self.xy(parent);
            let c = self.cell_position(p, r);
            let (lo, hi) = (c - half, c + half);
            let crosses = |path: &Path| {
                let pts = path.points();
                pts.windows(2).any(|w| segment_in_rect(w[0], w[1], lo, hi))
            };
            let mut overlap = crosses(avoid) || avoid2.is_some_and(crosses);
            // Always move at least a cell.
            if !overlap && p == start_xy {
                overlap = true;
            }
            if !overlap && self.check_destination(Some(m), units, p, r) {
                self.tunneling = false;
                let path = self.build_actual_path(m, units, from, parent, false);
                self.finish_search();
                return Some(path);
            }
            self.close(parent);
            self.examine_neighbors(m, units, parent, None, start_xy);
        }
        self.tunneling = false;
        self.finish_search();
        None
    }

    /// `Pathfinder::internal_findHierarchicalPath`: a coarse search across zone blocks that marks
    /// the blocks a path passes through as passable, so the cell search keeps to them. True if it
    /// found the goal (or, with `closest_ok`, got somewhere).
    fn hierarchical_path(&mut self, m: &Mover, from: Vec2n, to: Vec2n, closest_ok: bool) -> bool {
        let r = m.radius;
        let surfaces = m.surfaces;
        let crusher = false;
        let goal = self.clipped_cell(to);
        let start = self.clipped_cell(from);
        {
            let zones = self.zones(r);
            let z1 = zones.effective_zone(surfaces, false, zones.zone[start as usize]);
            let z2 = zones.effective_zone(surfaces, false, zones.zone[goal as usize]);
            if z1 != z2 {
                return false;
            }
        }
        self.start_search(start, Some(goal));
        let goal_xy = self.xy(goal);
        let goal_block_zone = self.zones(r).block_zone(surfaces, crusher, goal_xy.0 as usize, goal_xy.1 as usize);
        let goal_block = (goal_xy.0 as usize / ZONE_BLOCK_SIZE, goal_xy.1 as usize / ZONE_BLOCK_SIZE);
        let (bx_count, by_count) = self.zones(r).block_extent();
        let mut closest: Option<u32> = None;
        let mut closest_dist = i64::MAX;
        while let Some(parent) = self.pop_open() {
            let p = self.xy(parent);
            let parent_zone = self.zones(r).block_zone(surfaces, crusher, p.0 as usize, p.1 as usize);
            let (bx, by) = (p.0 as usize / ZONE_BLOCK_SIZE, p.1 as usize / ZONE_BLOCK_SIZE);
            if parent_zone == goal_block_zone && (bx, by) == goal_block {
                if parent != goal {
                    self.infos.allocate(goal);
                    self.infos.get_mut(goal).parent = parent;
                }
                self.build_hierarchical_path(r, goal);
                self.finish_search();
                return true;
            }
            let d = cells_apart_squared(goal_xy, p);
            if d < closest_dist {
                closest = Some(parent);
                closest_dist = d;
            }
            self.close(parent);
            let b = ZONE_BLOCK_SIZE as i32;
            let (bxi, byi) = (bx as i32, by as i32);
            // The four sides of the block, scanning out from the middle.
            let sides: [(bool, (i32, i32), (i32, i32), bool); 4] = [
                (bx > 0, (bxi * b, byi * b + b / 2), (-1, 0), true),
                (bx + 1 < bx_count, (bxi * b + b - 1, byi * b + b / 2), (1, 0), true),
                (by > 0, (bxi * b + b / 2, byi * b), (0, -1), false),
                (by + 1 < by_count, (bxi * b + b / 2, byi * b + b - 1), (0, 1), false),
            ];
            for (exists, base, delta, vertical) in sides {
                if !exists {
                    continue;
                }
                let mut examined: Vec<u32> = Vec::with_capacity(ZONE_BLOCK_SIZE);
                for k in 1..=ZONE_BLOCK_SIZE as i32 {
                    let mut offset = k >> 1;
                    if k & 1 == 1 {
                        offset = -offset;
                    }
                    let scan = if vertical { (base.0, base.1 + offset) } else { (base.0 + offset, base.1) };
                    let Some(si) = self.cell_index(scan.0, scan.1) else { continue };
                    let si = si as u32;
                    if (self.infos.is_open(si) || self.infos.is_closed(si))
                        && parent_zone == self.zones(r).block_zone(surfaces, crusher, scan.0 as usize, scan.1 as usize)
                    {
                        break;
                    }
                    self.process_hierarchical_cell(r, surfaces, scan, delta, parent, goal, parent_zone, &mut examined);
                }
            }
        }
        if closest_ok && let Some(c) = closest {
            self.build_hierarchical_path(r, c);
            self.finish_search();
            return true;
        }
        self.finish_search();
        false
    }

    /// `Pathfinder::processHierarchicalCell`: steps from a block's edge cell into the next block.
    #[allow(clippy::too_many_arguments)]
    fn process_hierarchical_cell(
        &mut self,
        r: CellRadius,
        surfaces: Surfaces,
        scan: (i32, i32),
        delta: (i32, i32),
        parent: u32,
        goal: u32,
        parent_zone: u32,
        examined: &mut Vec<u32>,
    ) {
        if parent_zone == UNINITIALIZED_ZONE {
            return;
        }
        let zones = self.zones(r);
        if parent_zone != zones.block_zone(surfaces, false, scan.0 as usize, scan.1 as usize) {
            return;
        }
        let Some(si) = self.cell_index(scan.0, scan.1) else { return };
        let si = si as u32;
        // Generals skips cells the search hasn't given state yet; every cell has state here, so
        // only the lists matter.
        if self.infos.is_open(si) || self.infos.is_closed(si) {
            return;
        }
        let adj = (scan.0 + delta.0, scan.1 + delta.1);
        let Some(ai) = self.cell_index(adj.0, adj.1) else { return };
        let ai = ai as u32;
        if self.infos.is_open(ai) || self.infos.is_closed(ai) {
            return;
        }
        let parent_global = zones.effective_zone(surfaces, false, parent_zone);
        let new_zone = zones.block_zone(surfaces, false, adj.0 as usize, adj.1 as usize);
        if zones.effective_zone(surfaces, false, new_zone) != parent_global {
            return;
        }
        if examined.contains(&new_zone) {
            return;
        }
        self.infos.allocate(si);
        if !self.infos.is_open(si) && !self.infos.is_closed(si) {
            self.close(si);
        }
        self.infos.allocate(ai);
        let pxy = self.xy(parent);
        let mut cur = octile_distance(adj, pxy);
        let rem = octile_distance(adj, self.xy(goal));
        if self.pinched(r, ai as usize) || self.pinched(r, si as usize) {
            cur += 2 * COST_ORTHOGONAL;
        } else {
            examined.push(new_zone);
        }
        let cost = self.infos.get(parent).cost_so_far + cur;
        let e = self.infos.get_mut(ai);
        e.cost_so_far = cost;
        e.total_cost = cost + rem;
        e.parent = parent;
        self.infos.put_on_sorted_open_list(&mut self.open, ai);
    }

    /// `Pathfinder::buildHierarchicalPath`: marks the blocks of the coarse path passable, and the
    /// blocks round its start, so the unit can get round friends near it.
    fn build_hierarchical_path(&mut self, r: CellRadius, goal: u32) {
        let mut cell = goal;
        loop {
            let (x, y) = self.xy(cell);
            self.zones_mut(r).set_passable(x as usize, y as usize, true);
            match self.infos.parent(cell) {
                Some(p) => cell = p,
                None => break,
            }
        }
        let (x, y) = self.xy(cell);
        let reach = ZONE_BLOCK_SIZE as i32;
        for i in (x - reach).max(0)..=(x + reach).min(self.width as i32 - 1) {
            for j in (y - reach).max(0)..=(y + reach).min(self.height as i32 - 1) {
                self.zones_mut(r).set_passable(i as usize, j as usize, true);
            }
        }
    }

    /// `Pathfinder::buildActualPath`: the cells from the start to `goal`, optimised.
    fn build_actual_path(&mut self, m: &Mover, units: &UnitTable, from: Vec2n, goal: u32, blocked: bool) -> Path {
        let mut goal = goal;
        if self.pinched(m.radius, goal as usize)
            && let Some(p) = self.infos.parent(goal)
            && !self.pinched(m.radius, p as usize)
        {
            goal = p;
        }
        let mut path = self.prepend_cells(m.radius, from, goal);
        self.optimize(&mut path, m, units, blocked);
        path
    }

    /// `Pathfinder::prependCells`: walks back from `goal` to the start cell, marking each block
    /// passable; the unit's own position starts the path.
    fn prepend_cells(&mut self, r: CellRadius, from: Vec2n, goal: u32) -> Path {
        let mut path = Path::default();
        let mut cell = goal;
        let mut prev: Option<u32> = None;
        let goal_alone = self.infos.parent(goal).is_none();
        while let Some(parent) = self.infos.parent(cell) {
            let (x, y) = self.xy(cell);
            self.zones_mut(r).set_passable(x as usize, y as usize, true);
            let pos = self.cell_position((x, y), r);
            let cliff = self.kind(r, cell as usize) == CellType::Cliff;
            let prev_cliff = prev.is_some_and(|p| self.kind(r, p as usize) == CellType::Cliff);
            let mut can_optimize = true;
            if cliff {
                if prev.is_some()
                    && !prev_cliff
                    && let Some(n) = path.nodes.first_mut()
                {
                    n.can_optimize = false;
                }
            } else if prev_cliff {
                can_optimize = false;
            }
            path.prepend(pos, can_optimize);
            if self.infos.get(cell).blocked_by_ally {
                path.blocked_by_ally = true;
            }
            prev = Some(cell);
            cell = parent;
        }
        let (x, y) = self.xy(cell);
        self.zones_mut(r).set_passable(x as usize, y as usize, true);
        if goal_alone {
            path.prepend(self.cell_position((x, y), r), true);
        }
        if path.first() != Some(from) {
            path.prepend(from, true);
        }
        path
    }

    /// `Path::optimize`: from each node, the farthest later node in a clear line becomes the next.
    fn optimize(&self, path: &mut Path, m: &Mover, units: &UnitTable, blocked: bool) {
        let n = path.nodes.len();
        if n == 0 {
            return;
        }
        let cell = self.cell;
        let mut anchor = 0;
        while anchor + 1 < n {
            // The farthest node optimisation may reach: up to a node that keeps its corner.
            let mut far = anchor + 1;
            while far + 1 < n {
                if !path.nodes[far].can_optimize {
                    break;
                }
                far += 1;
            }
            let mut next = None;
            let mut node = far;
            while node > anchor {
                let (a, b) = (path.nodes[anchor].pos, path.nodes[node].pos);
                let mut passable = self.is_line_passable(m, units, a, b, blocked, false);
                if let Some(c) = self.cell_of(b) {
                    let i = self.index(c);
                    if self.kind(m.radius, i) == CellType::Cliff && !self.pinched(m.radius, i) {
                        passable = true;
                    }
                }
                if !passable {
                    // Straight, or diagonal, runs of cells are passable as they are.
                    let cells = |d: Vec2n| {
                        let d = d / cell;
                        (cell_coord(d.x.round_int()), cell_coord(d.y.round_int()))
                    };
                    let steps = |i: usize| cells(path.nodes[i + 1].pos - path.nodes[i].pos);
                    let (dx, dy) = cells(b - a);
                    if dx.abs() == 1 && dy.abs() == 1 {
                        passable = true;
                    }
                    let run = |same: &dyn Fn((i32, i32)) -> bool| (anchor + 1..node).all(|i| same(steps(i)));
                    let mut might = false;
                    if dx == 0 {
                        might = run(&|s| s.0 == 0);
                    }
                    if dy == 0 {
                        might = run(&|s| s.1 == 0);
                    }
                    if dx == dy {
                        might = run(&|s| s.0 == s.1);
                    }
                    if dx == -dy {
                        might = run(&|s| s.1 == -s.0);
                    }
                    passable |= might;
                }
                if passable {
                    next = Some(node);
                    break;
                }
                node -= 1;
            }
            let next = next.unwrap_or(anchor + 1);
            path.nodes[anchor].next_optimized = Some(next as u32);
            anchor = next;
        }
        path.nodes[n - 1].next_optimized = None;
    }

    /// `Pathfinder::isLinePassable`: the unit can drive straight from `a` to `b`: no obstacle, no
    /// unit standing in the way, and (unless `allow_pinched`) no pinched cell.
    pub fn is_line_passable(&self, m: &Mover, units: &UnitTable, a: Vec2n, b: Vec2n, blocked: bool, allow_pinched: bool) -> bool {
        for (x, y) in line_cells(self.world_to_cell(a), self.world_to_cell(b)) {
            let Some(i) = self.cell_index(x, y) else { return true };
            let Some(info) = self.check_for_movement(m, units, (x, y), blocked) else { return false };
            if info.ally_fixed_count > 0 || info.enemy_fixed {
                return false;
            }
            if !allow_pinched && self.pinched(m.radius, i) {
                return false;
            }
            if !self.valid_movement_position(m, i) {
                return false;
            }
        }
        true
    }

    /// `Path::computePointOnPath`: where a unit at `pos` should steer for, and how far it still has
    /// to go along the path. On the path it heads for the next node (or the middle of the next leg
    /// when that is in sight); pushed off it, for a point back on it.
    pub fn point_on_path(&self, m: &Mover, units: &UnitTable, path: &Path, pos: Vec2n) -> (Vec2n, Num) {
        let pts: Vec<(usize, Vec2n)> = path.optimized().map(|i| (i, path.nodes[i].pos)).collect();
        let Some(&(_, last)) = pts.last() else { return (pos, Num::ZERO) };
        let mut on_path = last;
        let mut close: Option<usize> = None;
        let mut close_dist = Num::MAX;
        let mut total = Num::ZERO;
        let mut along_to_pos = Num::ZERO;
        for k in 1..pts.len() {
            let (a, b) = (pts[k - 1].1, pts[k].1);
            let seg = b - a;
            let len = seg.length();
            let dir = seg.normalize_or_zero();
            let mut along = dir.dot(pos - a);
            let point;
            if along < Num::ZERO {
                along = Num::ZERO;
                point = a;
            } else if along > len {
                if k + 1 == pts.len() {
                    along = len;
                    point = b;
                } else {
                    total += len;
                    continue;
                }
            } else {
                point = a + dir * along;
            }
            let d = pos.distance_squared(point);
            if d < close_dist {
                close_dist = d;
                close = Some(k - 1);
                on_path = point;
                along_to_pos = total + along;
            }
            total += len;
        }
        if let Some(c) = close.filter(|&c| c + 1 < pts.len()) {
            let (close_pos, next_pos) = (pts[c].1, pts[c + 1].1);
            let seg = next_pos - close_pos;
            let len = seg.length();
            let dir = seg.normalize_or_zero();
            let to = pos - close_pos;
            let mut along = dir.dot(to).max(Num::ZERO);
            let offset = (to.length_squared() - along * along).max(Num::ZERO).sqrt();
            let max_error = Num::int(3) * self.cell;
            let mut k = (offset / max_error).min(Num::ONE);
            let mut got = false;
            if self.is_line_passable(m, units, pos, next_pos, false, true) {
                on_path = next_pos;
                got = true;
                let mut ahead = along > len * Num::HALF;
                if !path.nodes[pts[c + 1].0].can_optimize {
                    ahead = false;
                }
                let mut very_close = false;
                if len - along < self.cell / Num::int(10) {
                    ahead = true;
                    very_close = true;
                }
                if ahead && let Some(&(_, after)) = pts.get(c + 2) {
                    let mid = (next_pos + after) * Num::HALF;
                    if very_close || self.is_line_passable(m, units, pos, mid, false, true) {
                        on_path = mid;
                    }
                }
            } else if k > Num::HALF {
                let at = along + Num::HALF * (len - along);
                let p = close_pos + dir * at;
                if self.is_line_passable(m, units, pos, p, false, true) {
                    on_path = p;
                    k = Num::HALF;
                    got = true;
                }
            }
            along += (Num::ONE - k) * (len - along);
            if !got {
                if along > len {
                    on_path = next_pos;
                } else {
                    on_path = close_pos + dir * along;
                    let d = (pos - on_path).abs();
                    if d.x < self.cell / Num::int(10)
                        && d.y < self.cell / Num::int(10)
                        && let Some(&(_, after)) = pts.get(c + 2)
                    {
                        on_path = after;
                    }
                }
            }
        }
        let mut dist = total - along_to_pos;
        let direct = on_path.distance(pos);
        if direct > dist && dist > self.cell / Num::int(10) {
            dist = direct;
        }
        (on_path, dist)
    }

    /// `Pathfinder::checkPathCost`: the cost of the cheapest route from `from` to `to`, a few
    /// hundred cells at most, in cost units (10 a cell); `None` if it isn't found.
    fn check_path_cost(&mut self, m: &Mover, from: Vec2n, to: Vec2n) -> Option<u32> {
        let goal = self.cell_of(to).map(|c| self.index(c) as u32)?;
        let start = self.cell_of(from).map(|c| self.index(c) as u32)?;
        if !self.valid_movement_position(m, start as usize) {
            return None;
        }
        self.start_search(start, Some(goal));
        let mut count = 0;
        while let Some(parent) = self.pop_open() {
            if parent == goal {
                let cost = self.infos.get(parent).total_cost;
                self.finish_search();
                return Some(cost);
            }
            self.close(parent);
            if count > MAX_CELL_COUNT {
                continue;
            }
            let p = self.xy(parent);
            let mut flags = [false; 8];
            for k in 0..8 {
                let (x, y) = (p.0 + DELTA[k].0, p.1 + DELTA[k].1);
                let Some(i) = self.cell_index(x, y) else { continue };
                let cell = i as u32;
                let on_list = self.infos.is_open(cell) || self.infos.is_closed(cell);
                if k >= 4 && !flags[ADJACENT[k - 4]] && !flags[ADJACENT[k - 3]] {
                    continue;
                }
                if !self.valid_movement_position(m, i) {
                    continue;
                }
                flags[k] = true;
                self.infos.allocate(cell);
                count += 1;
                let grandparent = self.infos.parent(parent).map(|g| self.xy(g));
                let cost = cost_so_far((x, y), p, self.infos.get(parent).cost_so_far, grandparent, self.pinched(m.radius, i));
                if on_list && self.infos.get(cell).cost_so_far <= cost {
                    continue;
                }
                let remaining = octile_distance((x, y), self.xy(goal));
                let e = self.infos.get_mut(cell);
                e.parent = parent;
                e.cost_so_far = cost;
                e.total_cost = cost + remaining;
                if self.infos.is_closed(cell) {
                    self.infos.remove_from_closed_list(&mut self.closed, cell);
                }
                if self.infos.is_open(cell) {
                    self.infos.remove_from_open_list(&mut self.open, cell);
                }
                self.infos.put_on_sorted_open_list(&mut self.open, cell);
            }
        }
        self.finish_search();
        None
    }

    /// `Pathfinder::checkForAdjust`: cell `c` will do as the unit's destination: no cliff, room to
    /// stop, reachable, and (for a group) not much further round from the group's point than the
    /// straight line.
    fn check_for_adjust(&mut self, m: &Mover, units: &UnitTable, from: Vec2n, c: (i32, i32), dest: Vec2n, group: Option<Vec2n>) -> Option<Vec2n> {
        let i = self.cell_index(c.0, c.1)?;
        if self.kind(m.radius, i) == CellType::Cliff {
            return None;
        }
        if !self.check_destination(Some(m), units, c, m.radius) {
            return None;
        }
        let mut adjusted = self.cell_position(c, m.radius);
        let exists = !self.quick_does_path_exist(m, from, dest) && self.quick_does_path_exist(m, dest, adjusted)
            || self.quick_does_path_exist(m, from, adjusted);
        if !exists {
            return None;
        }
        if let Some(g) = group {
            adjusted = self.tighten_path(m, units, from, adjusted, g);
            let cost = self.check_path_cost(m, g, adjusted).unwrap_or(0x7fff0000);
            if too_far_round(g - adjusted, self.cell, cost) {
                return None;
            }
        }
        Some(adjusted)
    }

    /// `Pathfinder::tightenPath`: the last cell on the line from `adjusted` to the group's point
    /// that would also do as a destination.
    fn tighten_path(&mut self, m: &Mover, units: &UnitTable, from: Vec2n, adjusted: Vec2n, group: Vec2n) -> Vec2n {
        let mut found = None;
        let cells = line_cells(self.world_to_cell(adjusted), self.world_to_cell(group));
        for &c in cells.iter().skip(1) {
            if self.cell_index(c.0, c.1).is_none() {
                break;
            }
            if let Some(p) = self.check_for_adjust(m, units, from, c, group, None) {
                found = Some(p);
            }
        }
        found.unwrap_or(adjusted)
    }

    /// `Pathfinder::adjustDestination`: a free cell at or near `dest` for this unit, searched in a
    /// spiral; with `group`, one not far round from the group's point. `exact` keeps the requested
    /// point when its cell is free (TheSuperHackers' fix for single units), and a one-cell unit's
    /// place within the cell when it isn't.
    pub fn adjust_destination(&mut self, m: &Mover, units: &UnitTable, from: Vec2n, dest: Vec2n, group: Option<Vec2n>, exact: bool) -> Option<Vec2n> {
        let r = m.radius;
        let cell_dest = self.corner_adjusted(dest, r);
        let (mut i, mut j) = self.world_to_cell(cell_dest);
        let start = (i, j);
        if let Some(p) = self.check_for_adjust(m, units, from, (i, j), dest, group) {
            return Some(if exact { dest } else { p });
        }
        const DIRECTIONS: [(i32, i32); 4] = [(1, 0), (0, 1), (-1, 0), (0, -1)];
        let mut limit = MAX_ADJUSTMENT_CELL_COUNT;
        let mut segment = 1;
        while limit > 0 {
            for (d, dir) in DIRECTIONS.iter().enumerate() {
                for _ in 0..segment {
                    i += dir.0;
                    j += dir.1;
                    limit -= 1;
                    if let Some(p) = self.check_for_adjust(m, units, from, (i, j), dest, group) {
                        // An exact destination keeps its place within the cell it moves to (for units
                        // centred in a cell; wider ones stand on their cell's corner).
                        let shifted = dest + Vec2n::new(Num::from_int((i - start.0) as i64), Num::from_int((j - start.1) as i64)) * self.cell;
                        return Some(if exact && group.is_none() && r.center { shifted } else { p });
                    }
                }
                if d & 1 == 1 {
                    segment += 1;
                }
            }
        }
        if group.is_some() {
            return self.adjust_destination(m, units, from, dest, None, false);
        }
        None
    }

    /// `Pathfinder::snapPosition`: the unit's cell position.
    pub fn snap_position(&self, r: CellRadius, pos: Vec2n) -> Vec2n {
        self.cell_position(self.unit_cell(pos, r), r)
    }

    /// `Pathfinder::snapClosestGoalPosition`: `pos` moved onto a cell the unit may stop on, if one
    /// is next to it.
    pub fn snap_closest_goal_position(&self, m: &Mover, units: &UnitTable, pos: Vec2n) -> Vec2n {
        let r = m.radius;
        let cell = self.unit_cell(pos, r);
        let snapped = self.cell_position(cell, r);
        if self.check_destination(Some(m), units, cell, r) {
            return snapped;
        }
        let around: Vec<(i32, i32)> = (cell.0 - 1..cell.0 + 2).flat_map(|i| (cell.1 - 1..cell.1 + 2).map(move |j| (i, j))).collect();
        if let Some(&c) = around.iter().find(|&&c| self.check_destination(Some(m), units, c, r)) {
            return self.cell_position(c, r);
        }
        if r.radius > 0 {
            return snapped;
        }
        let free = |c: &&(i32, i32)| self.cell_index(c.0, c.1).is_some_and(|i| self.goal_unit(i) == 0 || self.goal_unit(i) == m.id);
        if let Some(&c) = around.iter().find(free) {
            return self.cell_position(c, r);
        }
        let unfixed = |c: &&(i32, i32)| self.cell_index(c.0, c.1).is_some_and(|i| self.flags(i) != CellFlags::UnitPresentFixed);
        around.iter().find(unfixed).map_or(snapped, |&c| self.cell_position(c, r))
    }

    /// `Pathfinder::adjustToPossibleDestination`: the nearest cell to `dest` the unit can reach and
    /// stop on.
    pub fn adjust_to_possible_destination(&self, m: &Mover, units: &UnitTable, from: Vec2n, dest: Vec2n) -> Option<Vec2n> {
        let r = m.radius;
        let adjust = self.corner_adjusted(dest, r);
        let goal = self.cell_of(adjust)?;
        let start = self.clipped_cell(from) as usize;
        let zones = self.zones(r);
        let crusher = m.crusher > 0;
        let mut z1 = zones.effective_zone(m.surfaces, crusher, zones.zone[start]);
        let in_obstacle = self.kind(r, start) == CellType::Obstacle;
        if in_obstacle {
            z1 = zones.effective_zone(m.surfaces, crusher, zones.effective_terrain_zone(z1));
        }
        let gi = self.index(goal);
        let gxy = (goal.0 as i32, goal.1 as i32);
        if z1 == zones.effective_zone(m.surfaces, crusher, zones.zone[gi]) && self.check_destination(Some(m), units, gxy, r) {
            return Some(dest);
        }
        let possible = |c: (i32, i32)| {
            let Some(i) = self.cell_index(c.0, c.1) else { return false };
            if matches!(self.kind(r, i), CellType::Impassable | CellType::Obstacle | CellType::BridgeImpassable) {
                return false;
            }
            let mut z2 = zones.effective_zone(m.surfaces, crusher, zones.zone[i]);
            if in_obstacle {
                z2 = zones.effective_terrain_zone(z2);
            }
            z1 == z2 && self.check_destination(Some(m), units, c, r)
        };
        let (mut i, mut j) = gxy;
        let mut limit = MAX_ADJUSTMENT_CELL_COUNT;
        let mut delta = 1;
        while limit > 0 {
            for (dir, grow) in [((1, 0), false), ((0, 1), true), ((-1, 0), false), ((0, -1), true)] {
                for _ in 0..delta {
                    i += dir.0;
                    j += dir.1;
                    limit -= 1;
                    if possible((i, j)) {
                        return Some(self.cell_position((i, j), r));
                    }
                }
                if grow {
                    delta += 1;
                }
            }
        }
        None
    }

    /// `Pathfinder::moveAllies`: the idle friends standing on `path` that should be asked to move
    /// out of the way (`aiMoveAwayFromUnit`). Harvesters and construction units clear their whole
    /// path; others only when it squeezes past a friend.
    pub fn allies_in_the_way(&self, m: &Mover, units: &UnitTable, path: &Path) -> Vec<UnitId> {
        if !m.dozer && !m.harvester && !path.blocked_by_ally {
            return Vec::new();
        }
        let mut out = Vec::new();
        for node in path.nodes.iter().skip(1).rev() {
            let c = self.world_to_cell(node.pos);
            for (x, y) in m.radius.cells(c) {
                let Some(i) = self.cell_index(x, y) else { continue };
                let other = self.pos_unit(i);
                if other == 0 || other == m.id || (m.ignore != 0 && other == m.ignore) || out.contains(&other) {
                    continue;
                }
                let Some(u) = units.get(other) else { continue };
                if !m.allied(u.team) {
                    continue;
                }
                // Infantry walk through infantry, and only push vehicles when properly blocked.
                if m.infantry && (u.infantry || !path.blocked_by_ally) {
                    continue;
                }
                if u.moving || u.attacking || u.busy {
                    continue;
                }
                out.push(other);
            }
        }
        out
    }
}

/// `LineInRegion`: the segment passes through the rectangle (edges included).
fn segment_in_rect(a: Vec2n, b: Vec2n, lo: Vec2n, hi: Vec2n) -> bool {
    // Separating axes: the rectangle's two, then the segment's normal. No division, so no
    // overflow for short segments.
    if a.x.max(b.x) < lo.x || a.x.min(b.x) > hi.x || a.y.max(b.y) < lo.y || a.y.min(b.y) > hi.y {
        return false;
    }
    let d = b - a;
    let side = |c: Vec2n| d.perp_dot(c - a);
    let sides = [side(lo), side(Vec2n::new(hi.x, lo.y)), side(hi), side(Vec2n::new(lo.x, hi.y))];
    !(sides.iter().all(|&s| s > Num::ZERO) || sides.iter().all(|&s| s < Num::ZERO))
}

/// Squared distance between two cells, in cells.
fn cells_apart_squared(a: (i32, i32), b: (i32, i32)) -> i64 {
    let (dx, dy) = ((a.0 - b.0) as i64, (a.1 - b.1) as i64);
    dx * dx + dy * dy
}

/// `findClosestPath`'s ranking of a cell: its squared distance from the goal in cells, plus its
/// cost so far (in cells, `COST_TO_DISTANCE_FACTOR`) squared, times `cost_multiplier`.
fn closest_path_distance(cells_squared: i64, cost: u32, cost_multiplier: Num) -> Num {
    let d = Num::from_int(cells_squared);
    if cost_multiplier == Num::ZERO {
        return d;
    }
    let cost = Num::from_int(cost as i64) / Num::from_int(COST_ORTHOGONAL as i64);
    d.saturating_add(cost.saturating_mul(cost).saturating_mul(cost_multiplier))
}

/// `checkForAdjust`'s test that a group member's cell is too far round from the group's point
/// (`offset` from it): the path's cost exceeds 1.4 times the Manhattan distance, both counted
/// 10 to a cell (Generals' world units), the distances truncated.
fn too_far_round(offset: Vec2n, cell: Num, cost: u32) -> bool {
    let units = |v: Num| (v.abs() * Num::from_int(COST_ORTHOGONAL as i64) / cell).floor_int();
    14 * (units(offset.x) + units(offset.y)) < 10 * cost as i64
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(x: Num, y: Num) -> Vec2n {
        Vec2n::new(x, y)
    }

    fn i(x: i32, y: i32) -> Vec2n {
        v(Num::int(x), Num::int(y))
    }

    #[test]
    fn segments_meet_a_rectangle_edges_included() {
        let (lo, hi) = (i(0, 0), i(2, 2));
        assert!(segment_in_rect(i(-1, 1), i(3, 1), lo, hi), "straight across");
        assert!(!segment_in_rect(i(-1, 3), i(3, 3), lo, hi), "above it");
        // The boxes overlap, but the line passes the corner at (0, 2).
        assert!(!segment_in_rect(i(-2, 1), i(1, 4), lo, hi));
        assert!(segment_in_rect(i(-2, 0), i(1, 3), lo, hi), "through the corner");
        assert!(segment_in_rect(i(-1, 3), i(0, 2), lo, hi), "ending on the corner");
        assert!(segment_in_rect(i(1, 1), i(1, 1), lo, hi), "a point inside");
        for p in [i(3, 1), i(-1, 1), i(1, 3), i(1, -1)] {
            assert!(!segment_in_rect(p, p, lo, hi), "a point outside, at {p:?}");
        }
        // A leg a hair long, which a division would blow up.
        let hair = v(Num::ONE, Num::ONE + Num::EPSILON);
        assert!(segment_in_rect(i(1, 1), hair, lo, hi));
        assert!(!segment_in_rect(i(5, 5), i(5, 5) + (hair - i(1, 1)), lo, hi));
    }

    #[test]
    fn closest_cells_rank_by_distance_and_weighted_cost() {
        assert_eq!(cells_apart_squared((1, 2), (4, -2)), 25);
        assert_eq!(closest_path_distance(25, 300, Num::ZERO), Num::int(25));
        // 30 cost units are 3 cells: 9, times the multiplier.
        assert_eq!(closest_path_distance(25, 30, Num::ONE), Num::int(34));
        assert_eq!(closest_path_distance(25, 20, Num::HALF), Num::int(27));
        #[cfg(not(feature = "float-sim"))]
        assert_eq!(closest_path_distance(0, u32::MAX, Num::ONE), Num::MAX, "saturates");
    }

    #[test]
    fn a_group_member_is_too_far_round_past_one_and_four_tenths_of_the_straight_way() {
        let cell = Num::int(4);
        // 4 m is a cell, 10 cost units: too far round past a cost of 14.
        assert!(!too_far_round(i(4, 0), cell, 14));
        assert!(too_far_round(i(4, 0), cell, 15));
        // Either axis, either way, added.
        assert!(!too_far_round(i(-4, 4), cell, 28));
        assert!(too_far_round(i(-4, 4), cell, 29));
        // Distances are truncated to whole units first: 4.375 m is 10, 4.5 m is 11.
        let at = |x: i64, d: i64| v(Num::ratio(x, d), Num::ZERO);
        assert!(too_far_round(at(35, 8), cell, 15));
        assert!(!too_far_round(at(9, 2), cell, 15));
    }
}

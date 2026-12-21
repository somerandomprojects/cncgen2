//! Pathfind cells and the A* open list, ported from Generals' `PathfindCell`, `PathfindCellInfo`
//! and `PathfindCellList` (`Core/GameEngine/Source/GameLogic/AI/Pathfinder/PathfindCell.cpp`).
//!
//! Generals hands out a `PathfindCellInfo` from a pool to each cell a search touches; here every
//! cell has one, and a search epoch tells which belong to the current search.

/// Terrain classification of a cell (`PathfindCell::CellType`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[repr(u8)]
pub enum CellType {
    #[default]
    Clear = 0,
    Water = 1,
    Cliff = 2,
    Rubble = 3,
    /// Occupied by a structure or a solid prop.
    Obstacle = 4,
    BridgeImpassable = 5,
    /// Impassable to everything but aircraft.
    Impassable = 6,
}

/// What units are in or heading for a cell (`PathfindCell::CellFlags`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CellFlags {
    #[default]
    NoUnits,
    /// A unit is heading to this cell.
    UnitGoal,
    /// A unit is moving through this cell.
    UnitPresentMoving,
    /// A unit is standing in this cell, which is its goal.
    UnitPresentFixed,
    /// A unit is moving through this cell and another has it as its goal.
    UnitGoalOtherMoving,
}

/// `LocomotorSurfaceType` bits.
pub type Surfaces = u8;
pub const SURFACE_GROUND: Surfaces = 1 << 0;
pub const SURFACE_WATER: Surfaces = 1 << 1;
pub const SURFACE_CLIFF: Surfaces = 1 << 2;
pub const SURFACE_AIR: Surfaces = 1 << 3;
pub const SURFACE_RUBBLE: Surfaces = 1 << 4;

/// `Pathfinder::validLocomotorSurfacesForCellType`.
pub fn surfaces_for(t: CellType) -> Surfaces {
    match t {
        CellType::Clear => SURFACE_GROUND | SURFACE_AIR,
        CellType::Water => SURFACE_WATER | SURFACE_AIR,
        CellType::Cliff => SURFACE_CLIFF | SURFACE_AIR,
        CellType::Rubble => SURFACE_RUBBLE | SURFACE_AIR,
        CellType::Obstacle | CellType::BridgeImpassable | CellType::Impassable => SURFACE_AIR,
    }
}

pub const COST_ORTHOGONAL: u32 = 10;
pub const COST_DIAGONAL: u32 = 14;

pub const NONE: u32 = u32::MAX;

/// Per-cell search state (`PathfindCellInfo`).
#[derive(Debug, Clone, Copy)]
pub struct Info {
    /// Search this belongs to; anything else is stale.
    pub epoch: u32,
    pub next_open: u32,
    pub prev_open: u32,
    pub parent: u32,
    pub total_cost: u32,
    pub cost_so_far: u32,
    pub open: bool,
    pub closed: bool,
    /// A fixed ally stands in the way of the step into this cell.
    pub blocked_by_ally: bool,
}

impl Default for Info {
    fn default() -> Self {
        Info {
            epoch: 0,
            next_open: NONE,
            prev_open: NONE,
            parent: NONE,
            total_cost: 0,
            cost_so_far: 0,
            open: false,
            closed: false,
            blocked_by_ally: false,
        }
    }
}

/// Head and tail of the open (or closed) list (`PathfindCellList`).
#[derive(Debug, Clone, Copy)]
pub struct CellList {
    pub head: u32,
    pub tail: u32,
}

impl Default for CellList {
    fn default() -> Self {
        CellList { head: NONE, tail: NONE }
    }
}

impl CellList {
    pub fn is_empty(&self) -> bool {
        self.head == NONE
    }
}

/// Search state of every cell, with the open and closed lists threaded through it.
#[derive(Debug, Clone, Default)]
pub struct Infos {
    pub info: Vec<Info>,
    epoch: u32,
    allocated: u32,
}

impl Infos {
    pub fn new(cells: usize) -> Infos {
        Infos { info: vec![Info::default(); cells], epoch: 1, allocated: 0 }
    }

    /// Forgets every cell's search state (`cleanOpenAndClosedLists`).
    pub fn reset(&mut self) {
        self.epoch = self.epoch.wrapping_add(1);
        if self.epoch == 0 {
            self.info.iter_mut().for_each(|i| *i = Info::default());
            self.epoch = 1;
        }
    }

    pub fn has_info(&self, cell: u32) -> bool {
        self.info[cell as usize].epoch == self.epoch
    }

    /// `PathfindCell::allocateInfo`: fresh search state for a cell this search hasn't touched.
    /// True if the cell is new to the search.
    pub fn allocate(&mut self, cell: u32) -> bool {
        let epoch = self.epoch;
        let i = &mut self.info[cell as usize];
        if i.epoch != epoch {
            *i = Info { epoch, ..Info::default() };
            self.allocated += 1;
            return true;
        }
        false
    }

    /// Cells given search state since the count was last taken.
    pub fn take_allocated(&mut self) -> u32 {
        std::mem::take(&mut self.allocated)
    }

    pub fn get(&self, cell: u32) -> &Info {
        &self.info[cell as usize]
    }

    pub fn get_mut(&mut self, cell: u32) -> &mut Info {
        &mut self.info[cell as usize]
    }

    pub fn is_open(&self, cell: u32) -> bool {
        self.has_info(cell) && self.get(cell).open
    }

    pub fn is_closed(&self, cell: u32) -> bool {
        self.has_info(cell) && self.get(cell).closed
    }

    pub fn parent(&self, cell: u32) -> Option<u32> {
        let i = self.get(cell);
        (i.epoch == self.epoch && i.parent != NONE).then_some(i.parent)
    }

    /// `PathfindCell::startPathfind`.
    pub fn start(&mut self, cell: u32, total_cost: u32) {
        self.allocate(cell);
        let i = self.get_mut(cell);
        i.next_open = NONE;
        i.prev_open = NONE;
        i.parent = NONE;
        i.cost_so_far = 0;
        i.total_cost = total_cost;
        i.open = false;
        i.closed = false;
    }

    /// TheSuperHackers' tie-break (`hasHigherPriority`): lower total cost first, then the cell
    /// further along (greater cost so far); equal on both keeps insertion order.
    fn has_higher_priority(&self, a: u32, b: u32) -> bool {
        let (a, b) = (self.get(a), self.get(b));
        if a.total_cost == b.total_cost {
            return a.cost_so_far > b.cost_so_far;
        }
        a.total_cost < b.total_cost
    }

    fn total_cost_difference(&self, a: u32, b: u32) -> u32 {
        self.get(a).total_cost.abs_diff(self.get(b).total_cost)
    }

    /// `PathfindCellList::canReverseSort`: the new cell's total cost is closer to the tail's than
    /// to the head's, so walking back from the tail finds its place sooner.
    pub fn can_reverse_sort(&self, list: &CellList, cell: u32) -> bool {
        list.head != NONE && list.tail != NONE && self.total_cost_difference(list.head, cell) > self.total_cost_difference(list.tail, cell)
    }

    /// `PathfindCell::putOnSortedOpenList`.
    pub fn put_on_sorted_open_list(&mut self, list: &mut CellList, cell: u32) {
        if self.can_reverse_sort(list, cell) {
            self.reverse_insertion_sort(list, cell);
        } else {
            self.forward_insertion_sort(list, cell);
        }
    }

    fn forward_insertion_sort(&mut self, list: &mut CellList, cell: u32) {
        let me = self.get_mut(cell);
        me.open = true;
        me.closed = false;
        if list.head == NONE {
            me.prev_open = NONE;
            me.next_open = NONE;
            list.head = cell;
            list.tail = cell;
            return;
        }
        if self.has_higher_priority(cell, list.head) {
            let head = list.head;
            let me = self.get_mut(cell);
            me.prev_open = NONE;
            me.next_open = head;
            self.get_mut(head).prev_open = cell;
            list.head = cell;
            return;
        }
        let mut current = list.head;
        loop {
            let next = self.get(current).next_open;
            if next == NONE || self.has_higher_priority(cell, next) {
                break;
            }
            current = next;
        }
        let next = self.get(current).next_open;
        self.get_mut(cell).next_open = next;
        if next != NONE {
            self.get_mut(next).prev_open = cell;
        } else {
            list.tail = cell;
        }
        self.get_mut(current).next_open = cell;
        self.get_mut(cell).prev_open = current;
    }

    fn reverse_insertion_sort(&mut self, list: &mut CellList, cell: u32) {
        let me = self.get_mut(cell);
        me.open = true;
        me.closed = false;
        if list.tail == NONE {
            me.prev_open = NONE;
            me.next_open = NONE;
            list.tail = cell;
            list.head = cell;
            return;
        }
        if !self.has_higher_priority(cell, list.tail) {
            let tail = list.tail;
            let me = self.get_mut(cell);
            me.prev_open = tail;
            me.next_open = NONE;
            self.get_mut(tail).next_open = cell;
            list.tail = cell;
            return;
        }
        let mut current = list.tail;
        loop {
            let prev = self.get(current).prev_open;
            if prev == NONE || !self.has_higher_priority(cell, prev) {
                break;
            }
            current = prev;
        }
        let prev = self.get(current).prev_open;
        self.get_mut(cell).prev_open = prev;
        if prev != NONE {
            self.get_mut(prev).next_open = cell;
        } else {
            list.head = cell;
        }
        self.get_mut(current).prev_open = cell;
        self.get_mut(cell).next_open = current;
    }

    /// `PathfindCell::removeFromOpenList`.
    pub fn remove_from_open_list(&mut self, list: &mut CellList, cell: u32) {
        let Info { next_open: next, prev_open: prev, .. } = *self.get(cell);
        if next != NONE {
            self.get_mut(next).prev_open = prev;
        } else {
            list.tail = prev;
        }
        if prev != NONE {
            self.get_mut(prev).next_open = next;
        } else {
            list.head = next;
        }
        let me = self.get_mut(cell);
        me.open = false;
        me.next_open = NONE;
        me.prev_open = NONE;
    }

    /// `PathfindCell::putOnClosedList`: closed cells are pushed on the front.
    pub fn put_on_closed_list(&mut self, list: &mut CellList, cell: u32) {
        if self.get(cell).closed {
            return;
        }
        let head = list.head;
        let me = self.get_mut(cell);
        me.closed = true;
        me.prev_open = NONE;
        me.next_open = head;
        if head != NONE {
            self.get_mut(head).prev_open = cell;
        }
        list.head = cell;
    }

    /// `PathfindCell::removeFromClosedList`.
    pub fn remove_from_closed_list(&mut self, list: &mut CellList, cell: u32) {
        let Info { next_open: next, prev_open: prev, .. } = *self.get(cell);
        if next != NONE {
            self.get_mut(next).prev_open = prev;
        }
        if prev != NONE {
            self.get_mut(prev).next_open = next;
        } else {
            list.head = next;
        }
        let me = self.get_mut(cell);
        me.closed = false;
        me.next_open = NONE;
        me.prev_open = NONE;
    }
}

/// `octileDistance`: the 10/14 step costs, so the estimate never exceeds the true cost.
pub fn octile_distance(a: (i32, i32), b: (i32, i32)) -> u32 {
    let dx = (a.0 - b.0).unsigned_abs();
    let dy = (a.1 - b.1).unsigned_abs();
    COST_ORTHOGONAL * dx.max(dy) + (COST_DIAGONAL - COST_ORTHOGONAL) * dx.min(dy)
}

/// `PathfindCell::costSoFar`: the parent's cost plus the step (10 straight, 14 diagonal), a
/// diagonal's worth for a pinched cell, and a penalty for turning: 4 for 45°, 8 for 90°, 16 for
/// 135°.
pub fn cost_so_far(cell: (i32, i32), parent: (i32, i32), parent_cost: u32, grandparent: Option<(i32, i32)>, pinched: bool) -> u32 {
    let prev_dir = (parent.0 - cell.0, parent.1 - cell.1);
    let mut cost = parent_cost + if prev_dir.0 == 0 || prev_dir.1 == 0 { COST_ORTHOGONAL } else { COST_DIAGONAL };
    if pinched {
        cost += COST_DIAGONAL;
    }
    let mut turns = 0;
    if let Some(g) = grandparent {
        let dir = (g.0 - parent.0, g.1 - parent.1);
        if dir != prev_dir {
            let dot = dir.0 * prev_dir.0 + dir.1 * prev_dir.1;
            turns = match dot {
                d if d > 0 => 4,
                0 => 8,
                _ => 16,
            };
        }
    }
    cost + turns
}

#[cfg(test)]
mod tests {
    use super::*;

    // Ports of Tests/Google/Core/GameEngine/GameLogic/PathfindTieBreakingTest.cpp (the fixed,
    // non-retail mode).

    fn cell(infos: &mut Infos, i: u32, total: u32, progress: u32) {
        infos.allocate(i);
        infos.get_mut(i).total_cost = total;
        infos.get_mut(i).cost_so_far = progress;
    }

    #[test]
    fn shared_tie_breaking_is_stable_and_preserves_retail_ordering() {
        let mut infos = Infos::new(3);
        let mut open = CellList::default();
        let progress = [20, 50, 50];
        for i in 0..3 {
            cell(&mut infos, i, 100, progress[i as usize]);
            infos.put_on_sorted_open_list(&mut open, i);
        }
        for expected in [1, 2, 0] {
            assert_eq!(open.head, expected);
            infos.remove_from_open_list(&mut open, expected);
        }
        assert!(open.is_empty());
    }

    #[test]
    fn reverse_insertion_orders_costs_and_preserves_stable_ties() {
        let mut infos = Infos::new(7);
        let mut open = CellList::default();
        let total = [10, 100, 100, 100, 90, 100, 110];
        let progress = [0, 20, 50, 50, 5, 35, 0];
        for i in 0..7 {
            cell(&mut infos, i, total[i as usize], progress[i as usize]);
            // The low-cost head makes each subsequent insertion closer to the tail.
            if i >= 2 {
                assert!(infos.can_reverse_sort(&open, i), "cell {i}");
            }
            infos.put_on_sorted_open_list(&mut open, i);
        }
        // Higher progress wins equal-total ties; cells 2 and 3 retain insertion order.
        for expected in [0, 4, 2, 3, 5, 1, 6] {
            assert_eq!(open.head, expected);
            infos.remove_from_open_list(&mut open, expected);
        }
        assert!(open.is_empty());
    }

    #[test]
    fn octile_distance_uses_the_step_costs() {
        // costToGoal in the fixed mode: 10 per straight step, 14 per diagonal one.
        assert_eq!(octile_distance((0, 0), (5, 0)), 50);
        assert_eq!(octile_distance((0, 0), (3, 3)), 42);
        assert_eq!(octile_distance((2, 1), (7, 3)), 10 * 5 + 4 * 2);
    }

    #[test]
    fn turns_and_pinched_cells_cost_extra() {
        // Straight on: 10.
        assert_eq!(cost_so_far((2, 0), (1, 0), 10, Some((0, 0)), false), 20);
        // A diagonal step after a straight one: 14 plus 4 for the 45° turn.
        assert_eq!(cost_so_far((2, 1), (1, 0), 10, Some((0, 0)), false), 28);
        // A 90° turn: 10 plus 8.
        assert_eq!(cost_so_far((1, 1), (1, 0), 10, Some((0, 0)), false), 28);
        // Doubling back at 135°: 14 plus 16.
        assert_eq!(cost_so_far((0, 1), (1, 0), 10, Some((0, 0)), false), 40);
        // A pinched cell adds a diagonal step's cost.
        assert_eq!(cost_so_far((2, 0), (1, 0), 10, Some((0, 0)), true), 34);
        // The first step has no turn.
        assert_eq!(cost_so_far((1, 0), (0, 0), 0, None, false), 10);
    }
}

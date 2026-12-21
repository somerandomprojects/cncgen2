//! Connectivity zones, ported from Generals' `PathfindZoneManager` and `ZoneBlock`
//! (`Core/GameEngine/Source/GameLogic/AI/Pathfinder/PathfindZoneManager.cpp`, `ZoneBlock.cpp`).
//!
//! A zone is a 4-connected run of cells of one type. Zones are first found inside blocks of
//! `ZONE_BLOCK_SIZE`² cells, then joined across the map by equivalency tables: same type
//! (`hierarchical`), obstacles counted as clear (`terrain`), and the locomotor combinations
//! (ground+cliff, ground+water, ground+rubble, crushers over fences). Two cells a locomotor can
//! travel between have the same effective zone, so reachability is one lookup; the per-block zones
//! drive the coarse hierarchical search.

use super::cell::{CellType, SURFACE_AIR, SURFACE_CLIFF, SURFACE_GROUND, SURFACE_RUBBLE, SURFACE_WATER, Surfaces};

pub const ZONE_BLOCK_SIZE: usize = 10;
pub const UNINITIALIZED_ZONE: u32 = 0;

/// What zone equivalency cares about in a cell.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ZoneCell {
    pub kind: CellType,
    /// An obstacle crushers drive over (`isObstacleFence`).
    pub fence: bool,
}

/// `PathfindCell::waterGround`.
fn water_ground(t: ZoneCell, s: ZoneCell) -> bool {
    (t.kind == CellType::Clear && (s.kind as u8 & CellType::Water as u8) != 0)
        || (s.kind == CellType::Clear && (t.kind as u8 & CellType::Water as u8) != 0)
}

/// `PathfindCell::groundRubble`.
fn ground_rubble(t: ZoneCell, s: ZoneCell) -> bool {
    (t.kind == CellType::Clear && s.kind == CellType::Rubble) || (s.kind == CellType::Clear && t.kind == CellType::Rubble)
}

/// `PathfindCell::groundCliff`.
fn ground_cliff(t: ZoneCell, s: ZoneCell) -> bool {
    (t.kind == CellType::Cliff && s.kind == CellType::Clear) || (t.kind == CellType::Clear && s.kind == CellType::Cliff)
}

/// `PathfindCell::terrain`: obstacles count as clear ground.
fn terrain(t: ZoneCell, s: ZoneCell) -> bool {
    let unobstructed = |k: CellType| if k == CellType::Obstacle { CellType::Clear } else { k };
    unobstructed(t.kind) == unobstructed(s.kind)
}

/// `PathfindCell::crusherGround`: a fence next to clear ground.
fn crusher_ground(t: ZoneCell, s: ZoneCell) -> bool {
    (t.kind == CellType::Obstacle && t.fence && s.kind == CellType::Clear) || (s.kind == CellType::Obstacle && s.fence && t.kind == CellType::Clear)
}

/// `ZoneBlock::resolveZones`: two zones are one; everything equivalent to either maps to the lower.
fn resolve_zones(src: u32, target: u32, ze: &mut [u32]) {
    let src = ze[src as usize];
    let target = ze[target as usize];
    let fin = if target < src { ze[target as usize] } else { ze[src as usize] };
    for z in ze.iter_mut() {
        if *z == target || *z == src {
            *z = fin;
        }
    }
}

/// `ZoneBlock::resolveBlockZones`.
fn resolve_block_zones(src: u32, target: u32, ze: &mut [u32]) {
    let (from, to) = if target < src { (src, target) } else { (target, src) };
    for z in ze.iter_mut() {
        if *z == from {
            *z = to;
        }
    }
}

/// `ZoneBlock::flattenZones`.
fn flatten_zones(zones: &mut [u32], hierarchical: &[u32]) {
    for i in 0..zones.len() {
        let z1 = zones[i];
        let z2 = hierarchical[z1 as usize];
        let z1 = zones[z2 as usize];
        zones[i] = hierarchical[z1 as usize];
    }
    for i in 0..zones.len() {
        let (z1, z2) = (zones[i], hierarchical[i]);
        if z1 != z2 {
            resolve_zones(z1, z2, zones);
        }
    }
}

#[derive(Debug, Clone, Default)]
struct ZoneBlock {
    first_zone: u32,
    num_zones: u32,
    ground_cliff: Vec<u32>,
    ground_water: Vec<u32>,
    ground_rubble: Vec<u32>,
    crusher: Vec<u32>,
    passable: bool,
}

impl ZoneBlock {
    /// `ZoneBlock::getEffectiveZone`.
    fn effective_zone(&self, surfaces: Surfaces, crusher: bool, zone: u32) -> u32 {
        if zone == UNINITIALIZED_ZONE {
            return zone;
        }
        if surfaces & SURFACE_AIR != 0 {
            return 1;
        }
        if surfaces & SURFACE_GROUND != 0 && surfaces & SURFACE_WATER != 0 && surfaces & SURFACE_CLIFF != 0 {
            return 1;
        }
        if self.num_zones < 2 {
            return self.first_zone;
        }
        if zone < self.first_zone || zone >= self.first_zone + self.num_zones {
            return self.first_zone;
        }
        let mut zone = zone - self.first_zone;
        if crusher {
            zone = self.crusher[zone as usize] - self.first_zone;
        }
        if surfaces & SURFACE_GROUND != 0 && surfaces & SURFACE_CLIFF != 0 {
            return self.ground_cliff[zone as usize];
        }
        if surfaces & SURFACE_GROUND != 0 && surfaces & SURFACE_WATER != 0 {
            return self.ground_water[zone as usize];
        }
        if surfaces & SURFACE_GROUND != 0 && surfaces & SURFACE_RUBBLE != 0 {
            return self.ground_rubble[zone as usize];
        }
        zone + self.first_zone
    }
}

/// Zones of one cell map.
#[derive(Debug, Clone, Default)]
pub struct ZoneManager {
    width: usize,
    height: usize,
    /// Each cell's zone.
    pub zone: Vec<u32>,
    max_zone: u32,
    blocks: Vec<ZoneBlock>,
    blocks_x: usize,
    blocks_y: usize,
    ground_cliff: Vec<u32>,
    ground_water: Vec<u32>,
    ground_rubble: Vec<u32>,
    terrain: Vec<u32>,
    crusher: Vec<u32>,
    hierarchical: Vec<u32>,
}

impl ZoneManager {
    /// `PathfindZoneManager::calculateZones` over a `width`×`height` map (row-major by y).
    pub fn calculate(cells: &[ZoneCell], width: usize, height: usize) -> ZoneManager {
        assert_eq!(cells.len(), width * height);
        let at = |x: usize, y: usize| y * width + x;
        let mut zone = vec![UNINITIALIZED_ZONE; cells.len()];
        // Zone 0 is the "unset" flag.
        let mut max_zone = 1u32;
        let mut ze: Vec<u32> = vec![0];
        let blocks_x = width.div_ceil(ZONE_BLOCK_SIZE);
        let blocks_y = height.div_ceil(ZONE_BLOCK_SIZE);
        let block_bounds = |bx: usize, by: usize| {
            let (lx, ly) = (bx * ZONE_BLOCK_SIZE, by * ZONE_BLOCK_SIZE);
            (lx, ly, (lx + ZONE_BLOCK_SIZE - 1).min(width - 1), (ly + ZONE_BLOCK_SIZE - 1).min(height - 1))
        };
        // `ZoneBlock::applyZone`.
        let apply = |zone: &mut [u32], target: usize, source: usize, ze: &mut Vec<u32>| {
            let src = ze[zone[source] as usize];
            let tgt = ze[zone[target] as usize];
            if tgt == 0 {
                zone[target] = src;
            } else if tgt != src {
                resolve_zones(src, tgt, ze);
            }
        };
        for bx in 0..blocks_x {
            for by in 0..blocks_y {
                let (lx, ly, hx, hy) = block_bounds(bx, by);
                for y in ly..=hy {
                    for x in lx..=hx {
                        let i = at(x, y);
                        zone[i] = 0;
                        if x > lx && cells[i].kind == cells[at(x - 1, y)].kind {
                            apply(&mut zone, i, at(x - 1, y), &mut ze);
                        }
                        if y > ly && cells[i].kind == cells[at(x, y - 1)].kind {
                            apply(&mut zone, i, at(x, y - 1), &mut ze);
                        }
                        if zone[i] == 0 {
                            zone[i] = max_zone;
                            ze.push(max_zone);
                            max_zone += 1;
                        }
                    }
                }
            }
        }
        // Collapse into 1, 2, 3...
        let total = max_zone as usize;
        let mut collapsed = vec![0u32; total];
        max_zone = 1;
        for i in 1..total {
            let z = ze[i] as usize;
            if z == i {
                collapsed[i] = max_zone;
                max_zone += 1;
            } else {
                collapsed[i] = collapsed[z];
            }
        }
        for z in zone.iter_mut() {
            *z = collapsed[*z as usize];
        }

        let n = max_zone as usize;
        let mut blocks = vec![ZoneBlock::default(); blocks_x * blocks_y];
        for bx in 0..blocks_x {
            for by in 0..blocks_y {
                let (lx, ly, hx, hy) = block_bounds(bx, by);
                blocks[bx * blocks_y + by] = Self::block_zones(cells, &zone, width, (lx, ly, hx, hy));
            }
        }

        let identity: Vec<u32> = (0..n as u32).collect();
        let (mut ground_cliff_z, mut ground_water_z, mut ground_rubble_z) = (identity.clone(), identity.clone(), identity.clone());
        let (mut terrain_z, mut crusher, mut hierarchical) = (identity.clone(), identity.clone(), identity);
        let mut join = |t: usize, s: usize, zone: &[u32]| {
            let (tc, sc) = (cells[t], cells[s]);
            let apply = |table: &mut Vec<u32>| {
                let src = table[zone[s] as usize];
                let tgt = table[zone[t] as usize];
                if tgt != src {
                    resolve_zones(src, tgt, table);
                }
            };
            if tc.kind == sc.kind {
                apply(&mut hierarchical);
                return;
            }
            let mut other = true;
            if terrain(tc, sc) {
                apply(&mut terrain_z);
                other = false;
            }
            if crusher_ground(tc, sc) {
                apply(&mut crusher);
                other = false;
            }
            if other {
                if water_ground(tc, sc) {
                    apply(&mut ground_water_z);
                } else if ground_rubble(tc, sc) {
                    apply(&mut ground_rubble_z);
                } else if ground_cliff(tc, sc) {
                    apply(&mut ground_cliff_z);
                }
            }
        };
        for y in 0..height {
            for x in 0..width {
                let i = at(x, y);
                if x > 0 && zone[i] != zone[at(x - 1, y)] {
                    join(i, at(x - 1, y), &zone);
                }
                if y > 0 && zone[i] != zone[at(x, y - 1)] {
                    join(i, at(x, y - 1), &zone);
                }
            }
        }
        for i in 1..n {
            let z = hierarchical[i];
            hierarchical[i] = hierarchical[z as usize];
        }
        flatten_zones(&mut ground_cliff_z, &hierarchical);
        flatten_zones(&mut ground_water_z, &hierarchical);
        flatten_zones(&mut ground_rubble_z, &hierarchical);
        flatten_zones(&mut terrain_z, &hierarchical);
        flatten_zones(&mut crusher, &hierarchical);

        ZoneManager {
            width,
            height,
            zone,
            max_zone,
            blocks,
            blocks_x,
            blocks_y,
            ground_cliff: ground_cliff_z,
            ground_water: ground_water_z,
            ground_rubble: ground_rubble_z,
            terrain: terrain_z,
            crusher,
            hierarchical,
        }
    }

    /// `ZoneBlock::blockCalculateZones`.
    fn block_zones(cells: &[ZoneCell], zone: &[u32], width: usize, (lx, ly, hx, hy): (usize, usize, usize, usize)) -> ZoneBlock {
        let at = |x: usize, y: usize| y * width + x;
        let (mut min, mut max) = (u32::MAX, 0);
        for y in ly..=hy {
            for x in lx..=hx {
                min = min.min(zone[at(x, y)]);
                max = max.max(zone[at(x, y)]);
            }
        }
        let mut block = ZoneBlock { first_zone: min, num_zones: 1 + max - min, passable: true, ..ZoneBlock::default() };
        if block.num_zones == 1 {
            return block;
        }
        let identity: Vec<u32> = (0..block.num_zones).map(|i| i + min).collect();
        block.ground_cliff = identity.clone();
        block.ground_water = identity.clone();
        block.ground_rubble = identity.clone();
        block.crusher = identity;
        let apply = |table: &mut Vec<u32>, t: usize, s: usize| {
            let src = table[(zone[s] - min) as usize];
            let tgt = table[(zone[t] - min) as usize];
            if src != tgt {
                resolve_block_zones(src, tgt, table);
            }
        };
        for y in ly..=hy {
            for x in lx..=hx {
                let i = at(x, y);
                let mut link = |s: usize| {
                    if zone[i] == zone[s] {
                        return;
                    }
                    let (tc, sc) = (cells[i], cells[s]);
                    if water_ground(tc, sc) {
                        apply(&mut block.ground_water, i, s);
                    }
                    if ground_rubble(tc, sc) {
                        apply(&mut block.ground_rubble, i, s);
                    }
                    if ground_cliff(tc, sc) {
                        apply(&mut block.ground_cliff, i, s);
                    }
                    if crusher_ground(tc, sc) {
                        apply(&mut block.crusher, i, s);
                    }
                };
                if x > lx {
                    link(at(x - 1, y));
                }
                if y > ly {
                    link(at(x, y - 1));
                }
            }
        }
        block
    }

    pub fn max_zone(&self) -> u32 {
        self.max_zone
    }

    /// `PathfindZoneManager::getEffectiveZone`: the zone a locomotor with `surfaces` sees.
    pub fn effective_zone(&self, surfaces: Surfaces, crusher: bool, zone: u32) -> u32 {
        if zone > self.max_zone {
            return 0;
        }
        if surfaces & SURFACE_AIR != 0 {
            return 1;
        }
        if surfaces & SURFACE_GROUND != 0 && surfaces & SURFACE_WATER != 0 && surfaces & SURFACE_CLIFF != 0 {
            return 1;
        }
        let mut zone = zone;
        if crusher {
            zone = self.crusher[zone as usize];
        }
        if surfaces & SURFACE_GROUND != 0 && surfaces & SURFACE_CLIFF != 0 {
            return self.ground_cliff[zone as usize];
        }
        if surfaces & SURFACE_GROUND != 0 && surfaces & SURFACE_WATER != 0 {
            return self.ground_water[zone as usize];
        }
        if surfaces & SURFACE_GROUND != 0 && surfaces & SURFACE_RUBBLE != 0 {
            return self.ground_rubble[zone as usize];
        }
        self.hierarchical[zone as usize]
    }

    /// `PathfindZoneManager::getEffectiveTerrainZone`: obstacles count as the ground around them.
    pub fn effective_terrain_zone(&self, zone: u32) -> u32 {
        self.hierarchical[self.terrain[zone as usize] as usize]
    }

    fn block_index(&self, x: usize, y: usize) -> Option<usize> {
        let (bx, by) = (x / ZONE_BLOCK_SIZE, y / ZONE_BLOCK_SIZE);
        (bx < self.blocks_x && by < self.blocks_y).then_some(bx * self.blocks_y + by)
    }

    /// `PathfindZoneManager::getBlockZone`: the cell's zone within its block, for `surfaces`.
    pub fn block_zone(&self, surfaces: Surfaces, crusher: bool, x: usize, y: usize) -> u32 {
        let Some(b) = self.block_index(x, y) else { return 0 };
        let z = self.blocks[b].effective_zone(surfaces, crusher, self.zone[y * self.width + x]);
        if z >= self.max_zone { UNINITIALIZED_ZONE } else { z }
    }

    pub fn block_extent(&self) -> (usize, usize) {
        (self.blocks_x, self.blocks_y)
    }

    pub fn clear_passable_flags(&mut self) {
        self.blocks.iter_mut().for_each(|b| b.passable = false);
    }

    pub fn set_all_passable(&mut self) {
        self.blocks.iter_mut().for_each(|b| b.passable = true);
    }

    pub fn set_passable(&mut self, x: usize, y: usize, passable: bool) {
        if let Some(b) = self.block_index(x, y) {
            self.blocks[b].passable = passable;
        }
    }

    pub fn is_passable(&self, x: usize, y: usize) -> bool {
        self.block_index(x, y).is_some_and(|b| self.blocks[b].passable)
    }

    pub fn size(&self) -> (usize, usize) {
        (self.width, self.height)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn map(rows: &[&str]) -> (Vec<ZoneCell>, usize, usize) {
        let (w, h) = (rows[0].len(), rows.len());
        let mut cells = vec![ZoneCell::default(); w * h];
        for (y, row) in rows.iter().enumerate() {
            for (x, c) in row.chars().enumerate() {
                cells[y * w + x] = match c {
                    '#' => ZoneCell { kind: CellType::Obstacle, fence: false },
                    'f' => ZoneCell { kind: CellType::Obstacle, fence: true },
                    '^' => ZoneCell { kind: CellType::Cliff, fence: false },
                    _ => ZoneCell::default(),
                };
            }
        }
        (cells, w, h)
    }

    fn zone_at(z: &ZoneManager, surfaces: Surfaces, crusher: bool, x: usize, y: usize) -> u32 {
        z.effective_zone(surfaces, crusher, z.zone[y * z.width + x])
    }

    #[test]
    fn clear_ground_split_by_a_wall_is_two_zones_across_blocks() {
        // 24 wide, so the halves span several blocks each.
        let mut rows = vec![".........................."; 14];
        rows[7] = "##########################";
        let (cells, w, h) = map(&rows);
        let z = ZoneManager::calculate(&cells, w, h);
        let g = SURFACE_GROUND;
        assert_eq!(zone_at(&z, g, false, 0, 0), zone_at(&z, g, false, 25, 6), "one side is one zone, block borders or not");
        assert_eq!(zone_at(&z, g, false, 3, 8), zone_at(&z, g, false, 22, 13));
        assert_ne!(zone_at(&z, g, false, 0, 0), zone_at(&z, g, false, 0, 13), "the wall separates them");
        // Through the wall, as for a unit leaving a building: one terrain zone.
        let tz = |x, y| z.effective_terrain_zone(z.zone[y * w + x]);
        assert_eq!(tz(0, 0), tz(0, 13));
        // Aircraft see a single zone.
        assert_eq!(zone_at(&z, SURFACE_AIR, false, 0, 0), zone_at(&z, SURFACE_AIR, false, 0, 13));
    }

    #[test]
    fn crushers_join_zones_across_fences_and_climbers_across_cliffs() {
        let mut rows = vec!["............"; 12];
        rows[5] = "ffffffffffff";
        let (cells, w, h) = map(&rows);
        let z = ZoneManager::calculate(&cells, w, h);
        let g = SURFACE_GROUND;
        assert_ne!(zone_at(&z, g, false, 1, 1), zone_at(&z, g, false, 1, 10));
        assert_eq!(zone_at(&z, g, true, 1, 1), zone_at(&z, g, true, 1, 10), "a crusher drives over the fence");

        let mut rows = vec!["............"; 12];
        rows[5] = "^^^^^^^^^^^^";
        let (cells, w, h) = map(&rows);
        let z = ZoneManager::calculate(&cells, w, h);
        assert_ne!(zone_at(&z, g, false, 1, 1), zone_at(&z, g, false, 1, 10));
        assert_eq!(zone_at(&z, g | SURFACE_CLIFF, false, 1, 1), zone_at(&z, g | SURFACE_CLIFF, false, 1, 10));
    }

    #[test]
    fn a_wall_with_a_gap_is_one_zone() {
        let mut rows = vec!["......................"; 20];
        rows[12] = "#########.############";
        let (cells, w, h) = map(&rows);
        let z = ZoneManager::calculate(&cells, w, h);
        assert_eq!(zone_at(&z, SURFACE_GROUND, false, 0, 0), zone_at(&z, SURFACE_GROUND, false, 21, 19));
    }

    #[test]
    fn block_zones_are_local_to_their_block() {
        // A wall the height of the first block splits it; the halves join below the block.
        let mut rows = vec!["...................."; 20];
        for r in rows.iter_mut().take(10) {
            *r = ".....#..............";
        }
        let (cells, w, h) = map(&rows);
        let z = ZoneManager::calculate(&cells, w, h);
        let g = SURFACE_GROUND;
        assert_ne!(z.block_zone(g, false, 0, 0), z.block_zone(g, false, 9, 0), "split inside the block");
        assert_eq!(zone_at(&z, g, false, 0, 0), zone_at(&z, g, false, 9, 0), "joined round the wall's end");
    }
}

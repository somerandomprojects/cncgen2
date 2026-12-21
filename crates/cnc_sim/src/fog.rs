//! Fog of war: what each player sees and has explored, on a grid over the playable area, updated
//! five times a second from its units, structures and reveals, with terrain blocking the line of
//! sight. Allies share one vision. Targeting only engages what its side sees. How the local player
//! sees the fog (the shroud, hidden enemies, ghosts of structures) is the view's. `CNC_NO_FOG`
//! disables it.

use bevy::prelude::*;

use crate::lookup::LookupMap;
use crate::num::{Num, Vec2n, n};
use crate::pose::Pose;

use super::players::{PlayerId, Players, SLOTS};
use super::units::{Structure, Unit};
use super::{GameData, Step};

/// Vision grid cell, m.
const CELL: Num = Num::int(4);
/// Area around start positions and landmarks the grid covers, m (matches the nav grid and minimap).
const MARGIN: Num = Num::int(130);
/// Vision updates a second.
const UPDATES_PER_SECOND: u32 = 5;
const UPDATE_TICKS: u64 = (super::TICK_HZ / UPDATES_PER_SECOND) as u64;
/// Sight when the blueprint has none, m.
const UNIT_SIGHT: Num = Num::int(80);
const STRUCTURE_SIGHT: Num = Num::int(120);
/// Eye height of a vision source above its ground, m (vehicles/infantry; structures see from higher).
const UNIT_EYE: Num = Num::int(5);
const STRUCTURE_EYE: Num = Num::int(15);
/// Height of what's being looked at above its ground, m.
const TARGET_HEIGHT: Num = Num::int(3);
/// Extra sight per metre a source stands above the map's mean ground height, and its cap.
const HIGH_GROUND_GAIN: Num = Num::ratio(4, 1000);
const HIGH_GROUND_MAX: Num = Num::ratio(3, 10);
/// Reveals a circle for its owner and the owner's allies while it exists (UAVs, recon powers, flares).
#[derive(Component)]
#[require(crate::command::SimId)]
pub struct Reveal {
    pub team: PlayerId,
    pub radius: Num,
}

/// Hides an entity (effect, projectile, debris) owned by another player while its position is
/// outside the player's vision. Entities of the player's team are never hidden.
#[derive(Component, Clone, Copy)]
pub struct FogOwner(pub PlayerId);

/// Whether each player currently sees / has explored each grid cell. Allies share one vision:
/// everything is stamped into, and read from, the vision of the team's first player.
#[derive(Resource)]
pub struct Fog {
    /// Bevy XZ corner of cell (0, 0).
    min: Vec2n,
    width: usize,
    height: usize,
    /// Ground height at each cell centre, for line of sight.
    ground: Vec<Num>,
    mean_ground: Num,
    visible: [Vec<bool>; SLOTS],
    explored: [Vec<bool>; SLOTS],
    /// Whose vision each player sees through (see [`Players::vision_of`]).
    vision: [usize; SLOTS],
    disabled: bool,
    /// Counts vision updates, so views of the fog redraw only when it changed.
    updates: u64,
}

/// Grid cells within `radius` of `center` (by their centres), as a range of columns and rows.
fn span(min: Vec2n, width: usize, height: usize, center: Vec2n, radius: Num) -> (std::ops::Range<usize>, std::ops::Range<usize>) {
    let lo = (center - Vec2n::splat(radius) - min) / CELL;
    let hi = (center + Vec2n::splat(radius) - min) / CELL;
    let range = |lo: Num, hi: Num, len: usize| lo.floor_int().clamp(0, len as i64) as usize..hi.ceil_int().clamp(0, len as i64) as usize;
    (range(lo.x, hi.x, width), range(lo.y, hi.y, height))
}

fn cell_center(min: Vec2n, x: usize, y: usize) -> Vec2n {
    min + (Vec2n::new(Num::from_int(x as i64), Num::from_int(y as i64)) + Vec2n::splat(Num::HALF)) * CELL
}

impl Fog {
    /// A fog over `width` × `height` cells from `min`, with each cell's ground height.
    fn new(min: Vec2n, width: usize, height: usize, ground: Vec<Num>, disabled: bool) -> Fog {
        let cells = width * height;
        let mean_ground = ground.iter().copied().sum::<Num>() / Num::from_int(cells.max(1) as i64);
        Fog {
            min,
            width,
            height,
            ground,
            mean_ground,
            visible: std::array::from_fn(|_| vec![false; cells]),
            explored: std::array::from_fn(|_| vec![false; cells]),
            vision: std::array::from_fn(|i| i),
            disabled,
            updates: 0,
        }
    }

    fn cell(&self, p: Vec2n) -> Option<usize> {
        let c = (p - self.min) / CELL;
        let (x, y) = (c.x.floor_int(), c.y.floor_int());
        (x >= 0 && y >= 0 && (x as usize) < self.width && (y as usize) < self.height).then(|| y as usize * self.width + x as usize)
    }

    fn cell_center(&self, x: usize, y: usize) -> Vec2n {
        cell_center(self.min, x, y)
    }

    /// Whether `team` (or an ally) currently sees a Bevy-space XZ point.
    pub fn visible(&self, team: PlayerId, p: Vec2n) -> bool {
        self.disabled || self.cell(p).is_some_and(|i| self.visible[self.vision[team.index()]][i])
    }

    /// The grid: its corners (Bevy XZ, min and max), cells across and down.
    pub fn grid(&self) -> (Vec2n, Vec2n, usize, usize) {
        let size = Vec2n::new(Num::from_int(self.width as i64), Num::from_int(self.height as i64)) * CELL;
        (self.min, self.min + size, self.width, self.height)
    }

    pub fn disabled(&self) -> bool {
        self.disabled
    }

    /// Each cell's visible and explored flags for `team`, row by row.
    pub fn cells(&self, team: PlayerId) -> impl Iterator<Item = (bool, bool)> + '_ {
        let t = self.vision[team.index()];
        self.visible[t].iter().copied().zip(self.explored[t].iter().copied())
    }

    /// Vision updates so far; it changes whenever what a team sees may have.
    pub fn updates(&self) -> u64 {
        self.updates
    }

    /// Whether `team` (or an ally) has ever seen a Bevy-space XZ point.
    pub fn explored(&self, team: PlayerId, p: Vec2n) -> bool {
        self.disabled || self.cell(p).is_some_and(|i| self.explored[self.vision[team.index()]][i])
    }

    fn ground_at(&self, x: usize, y: usize) -> Num {
        self.ground[y.min(self.height - 1) * self.width + x.min(self.width - 1)]
    }

    fn see(&mut self, t: usize, x: usize, y: usize) {
        let i = y * self.width + x;
        self.visible[t][i] = true;
        self.explored[t][i] = true;
    }

    /// Marks cells within `radius` visible for `team` where terrain doesn't block the line of
    /// sight from an eye `eye` metres above the source's ground. Sources standing above the map's
    /// mean ground see further.
    fn stamp_los(&mut self, team: PlayerId, center: Vec2n, radius: Num, eye: Num) {
        let Some(src) = self.cell(center) else { return self.stamp(team, center, radius) };
        let (sx, sy) = ((src % self.width) as i64, (src / self.width) as i64);
        let eye_h = self.ground[src] + eye;
        let radius = radius * (Num::ONE + ((self.ground[src] - self.mean_ground) * HIGH_GROUND_GAIN).clamp(Num::ZERO, HIGH_GROUND_MAX));
        let (xs, ys) = span(self.min, self.width, self.height, center, radius);
        let r2 = radius * radius;
        let t = self.vision[team.index()];
        for y in ys {
            for x in xs.clone() {
                if self.cell_center(x, y).distance_squared(center) > r2 {
                    continue;
                }
                // March from the source towards the cell; blocked if any ground in between rises
                // above the straight line from the eye to the target.
                let (dx, dy) = (x as i64 - sx, y as i64 - sy);
                let steps = dx.abs().max(dy.abs());
                let target = self.ground_at(x, y) + TARGET_HEIGHT;
                // The cell `k / steps` of the way there, rounded half up.
                let along = |s: i64, d: i64, k: i64| ((2 * (s * steps + d * k) + steps) / (2 * steps)) as usize;
                let clear = (1..steps).all(|k| {
                    let line = eye_h + (target - eye_h) * Num::from_int(k) / Num::from_int(steps);
                    self.ground_at(along(sx, dx, k), along(sy, dy, k)) <= line
                });
                if clear {
                    self.see(t, x, y);
                }
            }
        }
    }

    /// Marks a disc visible (and explored) for `team`, ignoring terrain (airborne reveals).
    fn stamp(&mut self, team: PlayerId, center: Vec2n, radius: Num) {
        let (xs, ys) = span(self.min, self.width, self.height, center, radius);
        let r2 = radius * radius;
        let t = self.vision[team.index()];
        for y in ys {
            for x in xs.clone() {
                if self.cell_center(x, y).distance_squared(center) <= r2 {
                    self.see(t, x, y);
                }
            }
        }
    }
}

pub fn plugin(app: &mut App) {
    app.add_systems(Startup, setup).add_systems(FixedUpdate, update_vision.in_set(Step::Combat));
}

pub fn setup(mut commands: Commands, data: Res<GameData>) {
    let (min, max) = data.level.playable_bounds(MARGIN);
    let size = (max - min) / CELL;
    let (width, height) = (size.x.ceil_int().max(0) as usize, size.y.ceil_int().max(0) as usize);
    let disabled = std::env::var_os("CNC_NO_FOG").is_some();
    let ground = (0..width * height).map(|i| data.ground_n(cell_center(min, i % width, i / width)).y).collect();
    commands.insert_resource(Fog::new(min, width, height, ground, disabled));
}

/// Recomputes every team's vision from its units, structures and reveals.
#[allow(clippy::too_many_arguments)]
fn update_vision(
    tick: Res<super::SimTick>,
    mut fog: ResMut<Fog>,
    players: Res<Players>,
    data: Res<GameData>,
    // Lookup-only: stamping is the same in any order.
    mut sight: Local<LookupMap<String, Num>>,
    units: Query<(&Pose, &PlayerId, &Unit, Has<Structure>)>,
    reveals: Query<(&Pose, &Reveal)>,
) {
    if fog.disabled {
        return;
    }
    // The first tick, then every `UPDATE_TICKS`.
    if !tick.0.saturating_sub(1).is_multiple_of(UPDATE_TICKS) {
        return;
    }
    fog.updates += 1;
    fog.vision = std::array::from_fn(|i| players.vision_of(PlayerId(i as u8)).index());
    for cells in &mut fog.visible {
        cells.fill(false);
    }
    for (tf, team, unit, structure) in &units {
        let radius = *sight.get_or_insert_with(unit.def.clone(), || {
            let fallback = if structure { STRUCTURE_SIGHT } else { UNIT_SIGHT };
            data.catalog.unit(&unit.def).and_then(|d| d.awareness.as_ref()).map(|a| n(a.range)).filter(|r| *r > Num::ZERO).unwrap_or(fallback)
        });
        let eye = if structure { STRUCTURE_EYE } else { UNIT_EYE };
        fog.stamp_los(*team, tf.pos.xz(), radius, eye);
    }
    for (tf, reveal) in &reveals {
        fog.stamp(reveal.team, tf.pos.xz(), reveal.radius);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A strip of cells one row deep along X, with these ground heights.
    fn strip(heights: &[i32]) -> Fog {
        Fog::new(Vec2n::ZERO, heights.len(), 1, heights.iter().map(|h| Num::int(*h)).collect(), false)
    }

    fn seen(fog: &Fog) -> Vec<usize> {
        fog.cells(PlayerId(0)).enumerate().filter(|(_, (v, _))| *v).map(|(i, _)| i).collect()
    }

    #[test]
    fn a_ridge_hides_the_ground_close_behind_it() {
        // The eye 5 m up over cell 2, a 4 m ridge at cell 10, targets 3 m up: the line from the eye
        // to a cell `d` past the source clears the ridge (8 cells out) where 5 - 2 * 8 / d >= 4,
        // from d = 16 on, so cells 11 to 17 are hidden and 18 on are seen.
        let mut heights = vec![0; 40];
        heights[10] = 4;
        let mut fog = strip(&heights);
        fog.stamp_los(PlayerId(0), fog.cell_center(2, 0), Num::int(150), UNIT_EYE);
        let expected: Vec<usize> = (0..=10).chain(18..40).collect();
        assert_eq!(seen(&fog), expected);
    }

    #[test]
    fn sight_reaches_its_radius_and_further_from_high_ground() {
        // Cell centres are 4 m apart: 20 m of sight from cell 10's centre reaches 5 cells each way.
        let mut fog = strip(&[0; 40]);
        fog.stamp_los(PlayerId(0), fog.cell_center(10, 0), Num::int(20), UNIT_EYE);
        assert_eq!(seen(&fog), (5..=15).collect::<Vec<_>>());
        // Standing 150 m above the mean ground adds 0.4 % a metre, capped at 30 %: 26 m, 6 cells.
        let mut fog = strip(&[0; 40]);
        fog.ground[10] = Num::int(150);
        fog.stamp_los(PlayerId(0), fog.cell_center(10, 0), Num::int(20), UNIT_EYE);
        assert_eq!(seen(&fog), (4..=16).collect::<Vec<_>>());
    }

    #[test]
    fn sight_lines_across_the_grid_pass_through_the_cells_under_them() {
        // From cell (0, 0), the line to (3, 2) crosses x = 1 at y = 2/3, inside cell (1, 1), which
        // is a 50 m wall; the line to (3, 1) crosses it at y = 1/3, in cell (1, 0).
        let (width, height) = (4, 3);
        let mut ground = vec![Num::ZERO; width * height];
        ground[width + 1] = Num::int(50);
        let mut fog = Fog::new(Vec2n::ZERO, width, height, ground, false);
        fog.stamp_los(PlayerId(0), fog.cell_center(0, 0), Num::int(100), UNIT_EYE);
        let seen = seen(&fog);
        assert!(!seen.contains(&(2 * width + 3)), "behind the wall");
        assert!(seen.contains(&(width + 3)) && seen.contains(&3), "beside it");
    }
}

use super::search::UnitInfo;
use super::*;
use crate::num::n;

/// A ground point.
macro_rules! v {
    ($x:expr, $z:expr) => {
        Vec2n::new(n($x), n($z))
    };
}

type Span = std::ops::Range<usize>;

/// 40×40 grid of 1 m cells from (0, 0); `walls` are blocked (columns, rows) ranges.
#[test]
fn a_point_far_off_the_map_is_on_no_cell() {
    let g = grid(&[]);
    for p in [v!(40_000.0, -40_000.0), v!(-40_000.0, 20.0), v!(40_000.0, 20.0), v!(20.0, 40_000.0)] {
        assert_eq!(g.cell_of(p), None, "{p:?}");
        assert!(!g.passable_at(p, n(2.0)), "{p:?}");
    }
    assert!(g.cell_of(v!(20.0, 20.0)).is_some());
}

fn grid(walls: &[(Span, Span)]) -> NavGrid {
    let (w, h) = (40, 40);
    let mut blocked = vec![false; w * h];
    for (cols, rows) in walls {
        for r in rows.clone() {
            for c in cols.clone() {
                blocked[r * w + c] = true;
            }
        }
    }
    NavGrid::from_blocked(Vec2n::ZERO, Num::ONE, w, h, blocked)
}

const SMALL: CellRadius = CellRadius { radius: 0, center: true };
const BIG: CellRadius = CellRadius { radius: 1, center: false };

fn mover(id: UnitId, r: CellRadius) -> Mover {
    Mover { allies: 1, ..Mover::ground(id, r) }
}

fn ally() -> UnitInfo {
    UnitInfo { team: 0, ..UnitInfo::default() }
}

fn enemy() -> UnitInfo {
    UnitInfo { team: 1, ..UnitInfo::default() }
}

/// The optimised path stays off obstacles all the way.
fn clear_of_obstacles(g: &NavGrid, path: &Path) -> bool {
    path.points().windows(2).all(|s| {
        (0..=100).all(|k| {
            let p = s[0].lerp(s[1], Num::ratio(k, 100));
            g.cell_of(p).is_none_or(|c| !g.is_blocked(c))
        })
    })
}

#[test]
fn footprints_follow_generals_rounding() {
    // getRadiusAndCenter with Generals' 10-unit cells.
    let of = |bounding| CellRadius::of(n(bounding), Num::int(10));
    // A Ranger (6 across) fills one cell.
    assert_eq!(of(3.0), CellRadius { radius: 0, center: true });
    // Between one and two cells across rounds up to two, on a cell corner.
    assert_eq!(of(7.5), CellRadius { radius: 1, center: false });
    assert_eq!(of(10.0), CellRadius { radius: 1, center: false });
    // A Crusader (bounding circle 14.4) covers three by three.
    assert_eq!(of(14.4), CellRadius { radius: 1, center: true });
    // Nothing covers more than five by five.
    assert_eq!(of(25.0), CellRadius { radius: 2, center: true });
    assert_eq!(of(35.0), CellRadius { radius: 2, center: true });
    // Ours: infantry (radius 2) one 4 m cell, tanks (3.5) two by two.
    assert_eq!(CellRadius::of(Num::TWO, CELL_SIZE), SMALL);
    assert_eq!(CellRadius::of(Num::ratio(7, 2), CELL_SIZE), BIG);
}

#[test]
fn bresenham_lines_step_one_axis_at_a_time() {
    let cells = search::line_cells((0, 0), (4, 2));
    assert_eq!(cells.first(), Some(&(0, 0)));
    assert!(cells.contains(&(4, 2)));
    for w in cells.windows(2) {
        let (dx, dy) = ((w[1].0 - w[0].0).abs(), (w[1].1 - w[0].1).abs());
        assert_eq!(dx + dy, 1, "{cells:?}");
    }
}

#[test]
fn open_ground_is_one_straight_leg() {
    let mut g = grid(&[]);
    let units = UnitTable::default();
    let path = g.find_path(&mover(1, SMALL), &units, v!(2.3, 2.6), v!(30.5, 20.5)).expect("path");
    let pts = path.points();
    assert_eq!(pts.len(), 2, "{pts:?}");
    assert_eq!(pts[0], v!(2.3, 2.6), "starts at the unit");
    assert_eq!(pts[1], v!(30.5, 20.5), "ends at the goal cell's centre");
}

#[test]
fn path_goes_around_a_wall() {
    let mut g = grid(&[(20..21, 0..30)]);
    let path = g.find_path(&mover(1, SMALL), &UnitTable::default(), v!(5.5, 5.5), v!(35.5, 5.5)).expect("path");
    assert_eq!(path.last(), Some(v!(35.5, 5.5)));
    assert!(clear_of_obstacles(&g, &path), "crosses the wall: {:?}", path.points());
    assert!(path.points().iter().any(|p| p.y >= Num::int(30)), "must detour past the wall's end: {:?}", path.points());
}

#[test]
fn a_goal_on_an_obstacle_has_no_path_but_a_closest_one() {
    let mut g = grid(&[(29..37, 29..37)]);
    let m = mover(1, SMALL);
    let units = UnitTable::default();
    assert!(g.find_path(&m, &units, v!(2.5, 2.5), v!(33.5, 33.5)).is_none());
    let (path, end) = g.find_closest_path(&m, &units, v!(2.5, 2.5), v!(33.5, 33.5), false, Num::ZERO).expect("closest");
    assert_eq!(path.last(), Some(end));
    assert!(!g.is_blocked(g.cell_of(end).unwrap()));
    assert!(end.distance(v!(33.5, 33.5)) < Num::int(6), "stops just outside the block, at {end:?}");
}

#[test]
fn large_units_cannot_squeeze_through_narrow_gaps() {
    // A wall across z = 20 with a gap a cell wide at x = 19.
    let mut g = grid(&[(0..19, 20..21), (20..40, 20..21)]);
    let units = UnitTable::default();
    let (a, b) = (v!(19.5, 5.5), v!(19.5, 35.5));
    let small = g.find_path(&mover(1, SMALL), &units, a, b).expect("one cell wide fits");
    assert_eq!(small.last(), Some(b));
    assert!(g.find_path(&mover(2, BIG), &units, a, b).is_none(), "two cells wide doesn't");
    // With a gap two cells wide it fits.
    let mut g = grid(&[(0..19, 20..21), (21..40, 20..21)]);
    assert!(g.find_path(&mover(2, BIG), &units, a, b).is_some());
}

#[test]
fn a_unit_inside_an_obstacle_tunnels_out() {
    let mut g = grid(&[(10..15, 10..15)]);
    let path = g.find_path(&mover(1, SMALL), &UnitTable::default(), v!(12.5, 12.5), v!(30.5, 30.5)).expect("path");
    assert_eq!(path.last(), Some(v!(30.5, 30.5)));
}

#[test]
fn structures_block_and_unblock() {
    let mut g = grid(&[]);
    let before = g.revision();
    let f = Footprint { center: v!(20.0, 20.0), half_extents: v!(3.0, 3.0), angle: Angle::wrap(n(0.4)) };
    g.set_obstacle(7, &f, true);
    assert!(!g.passable_at(v!(20.0, 20.0), n(0.4)));
    assert_ne!(g.revision(), before);
    g.set_obstacle(7, &f, false);
    assert!(g.passable_at(v!(20.0, 20.0), n(0.4)));
}

#[test]
fn goal_reservations_keep_allies_off_but_not_enemies() {
    let mut g = grid(&[]);
    let mut units = UnitTable::default();
    units.insert(1, ally());
    units.insert(3, enemy());
    g.update_goal(1, SMALL, v!(10.5, 10.5));
    assert_eq!(g.goal_cell(1), Some((10, 10)));
    let c = (10, 10);
    assert!(!g.check_destination(Some(&mover(2, SMALL)), &units, c, SMALL), "an ally's goal");
    assert!(g.check_destination(Some(&mover(1, SMALL)), &units, c, SMALL), "its own goal");
    let foe = Mover { allies: 2, ..Mover::ground(4, SMALL) };
    assert!(g.check_destination(Some(&foe), &units, c, SMALL), "an enemy's goal doesn't stop us");
    // Standing on its goal, it is fixed there: enemies can't stop on it either, unless they crush it.
    g.update_pos(1, SMALL, v!(10.5, 10.5));
    assert_eq!(g.flags(10 * 40 + 10), CellFlags::UnitPresentFixed);
    assert!(!g.check_destination(Some(&foe), &units, c, SMALL));
    units.insert(1, UnitInfo { crushable: Some(0), ..ally() });
    assert!(g.check_destination(Some(&Mover { crusher: 1, ..foe }), &units, c, SMALL), "crushers stop on what they crush");
    g.remove_goal(1);
    assert_eq!(g.flags(10 * 40 + 10), CellFlags::UnitPresentMoving);
    assert!(g.check_destination(Some(&mover(2, SMALL)), &units, c, SMALL));
}

#[test]
fn a_fixed_unit_keeps_its_cell_from_passers_by() {
    let mut g = grid(&[]);
    g.update_goal(1, SMALL, v!(5.5, 5.5));
    g.update_pos(1, SMALL, v!(5.5, 5.5));
    g.update_pos(2, SMALL, v!(5.5, 5.5));
    assert_eq!(g.pos_unit(5 * 40 + 5), 1, "setPosUnit leaves a unit fixed on its goal");
    // Big footprints cover two by two cells round the corner they stand on.
    g.update_pos(9, BIG, v!(20.0, 20.0));
    for c in [(19, 19), (19, 20), (20, 19), (20, 20)] {
        assert_eq!(g.pos_unit(c.1 * 40 + c.0), 9, "{c:?}");
    }
    g.update_pos(9, BIG, v!(22.0, 20.0));
    assert_eq!(g.pos_unit(19 * 40 + 19), 0, "moving releases the old cells");
}

#[test]
fn paths_go_round_idle_friends_and_never_through_enemies() {
    let mut g = grid(&[]);
    let mut units = UnitTable::default();
    units.insert(5, ally());
    g.update_goal(5, SMALL, v!(15.5, 10.5));
    g.update_pos(5, SMALL, v!(15.5, 10.5));
    let m = mover(1, SMALL);
    let path = g.find_path(&m, &units, v!(5.5, 10.5), v!(25.5, 10.5)).expect("path");
    let passes =
        |path: &Path, c: Vec2n| path.points().windows(2).any(|s| (0..=100).any(|k| s[0].lerp(s[1], Num::ratio(k, 100)).distance(c) < Num::HALF));
    assert!(!passes(&path, v!(15.5, 10.5)), "drives into the friend: {:?}", path.points());
    // An enemy standing in a one-cell gap closes it.
    let mut g = grid(&[(0..19, 20..21), (20..40, 20..21)]);
    units.insert(6, enemy());
    g.update_goal(6, SMALL, v!(19.5, 20.5));
    g.update_pos(6, SMALL, v!(19.5, 20.5));
    assert!(g.find_path(&m, &units, v!(19.5, 5.5), v!(19.5, 35.5)).is_none());
}

#[test]
fn friends_in_a_gap_are_asked_to_move() {
    let mut g = grid(&[(0..19, 20..21), (20..40, 20..21)]);
    let mut units = UnitTable::default();
    units.insert(5, ally());
    g.update_goal(5, SMALL, v!(19.5, 20.5));
    g.update_pos(5, SMALL, v!(19.5, 20.5));
    let m = mover(1, SMALL);
    let path = g.find_path(&m, &units, v!(19.5, 5.5), v!(19.5, 35.5)).expect("squeezes past the friend");
    assert!(path.blocked_by_ally);
    assert_eq!(g.allies_in_the_way(&m, &units, &path), vec![5]);
    // A busy friend stays put.
    units.insert(5, UnitInfo { busy: true, ..ally() });
    assert!(g.allies_in_the_way(&m, &units, &path).is_empty());
}

#[test]
fn a_friend_moving_aside_clears_the_path() {
    let mut g = grid(&[]);
    let units = UnitTable::default();
    let m = mover(1, SMALL);
    let avoid = Path::straight(v!(2.5, 10.5), v!(30.5, 10.5));
    let away = g.move_away_from_path(&m, &units, v!(15.5, 10.5), SMALL, &avoid, None).expect("room to step aside");
    // getMoveAwayFromPath keeps one-cell units 0.75 cells either side of the path (a cell less a
    // quarter, plus half a cell for each centred unit): the next cell over does, and the search
    // tries +z before -z.
    assert_eq!(away.last(), Some(v!(15.5, 11.5)));
}

#[test]
fn destinations_spiral_out_from_a_taken_cell() {
    let mut g = grid(&[]);
    let mut units = UnitTable::default();
    units.insert(5, ally());
    g.update_goal(5, SMALL, v!(20.5, 20.5));
    let m = mover(1, SMALL);
    let from = v!(5.5, 5.5);
    // Free: the point itself, kept exactly for a lone unit.
    assert_eq!(g.adjust_destination(&m, &units, from, v!(10.2, 10.7), None, true), Some(v!(10.2, 10.7)));
    assert_eq!(g.adjust_destination(&m, &units, from, v!(10.2, 10.7), None, false), Some(v!(10.5, 10.5)));
    // Taken: the spiral's first step is to the right (+x).
    assert_eq!(g.adjust_destination(&m, &units, from, v!(20.5, 20.5), None, false), Some(v!(21.5, 20.5)));
    // An exact point keeps its place in the cell it moves to.
    assert_eq!(g.adjust_destination(&m, &units, from, v!(20.2, 20.7), None, true), Some(v!(21.2, 20.7)));
    g.update_goal(6, SMALL, v!(21.5, 20.5));
    units.insert(6, ally());
    // Then up (+z).
    assert_eq!(g.adjust_destination(&m, &units, from, v!(20.5, 20.5), None, false), Some(v!(21.5, 21.5)));
}

#[test]
fn zones_are_per_footprint() {
    let g = grid(&[(0..19, 20..21), (20..40, 20..21)]);
    let m = mover(1, SMALL);
    let (a, b) = (v!(19.5, 5.5), v!(19.5, 35.5));
    assert!(g.quick_does_path_exist(&m, a, b));
    assert!(!g.quick_does_path_exist(&mover(2, BIG), a, b));
}

#[test]
fn cells_beside_obstacles_are_pinched_and_lines_avoid_them() {
    let g = grid(&[(10..11, 10..11)]);
    assert!(g.pinched(SMALL, 10 * 40 + 11), "beside the obstacle");
    assert!(!g.pinched(SMALL, 10 * 40 + 13));
    let m = mover(1, SMALL);
    let units = UnitTable::default();
    assert!(!g.is_line_passable(&m, &units, v!(5.5, 11.5), v!(15.5, 11.5), false, false));
    assert!(g.is_line_passable(&m, &units, v!(5.5, 12.5), v!(15.5, 12.5), false, false));
}

#[test]
fn steering_heads_for_the_next_node_in_sight() {
    let g = grid(&[]);
    let path = Path::through(&[v!(0.5, 0.5), v!(10.5, 0.5), v!(10.5, 10.5)]);
    let m = mover(1, SMALL);
    let units = UnitTable::default();
    let (goal, dist) = g.point_on_path(&m, &units, &path, v!(2.5, 0.5));
    assert_eq!(goal, v!(10.5, 0.5));
    assert!((dist - Num::int(18)).abs() < Num::ratio(1, 1000), "{dist}");
    // Past half way along a leg, it looks to the middle of the next one.
    let (goal, _) = g.point_on_path(&m, &units, &path, v!(8.5, 0.5));
    assert_eq!(goal, v!(10.5, 5.5));
}

#[test]
fn cliffs_get_a_pinched_border() {
    let mut cliff = vec![false; 20 * 20];
    cliff[10 * 20 + 10] = true;
    let g = NavGrid::from_cliffs(Vec2n::ZERO, Num::ONE, 20, 20, cliff);
    assert!(g.is_blocked((10, 10)));
    assert!(!g.is_blocked((11, 11)));
    assert!(g.pinched(SMALL, 11 * 20 + 11), "the border");
    assert!(!g.pinched(SMALL, 10 * 20 + 12));
}

#[test]
fn props_block_cells_whose_middle_is_solid_and_thin_walls_still_block() {
    let mut g = grid(&[]);
    // A 3 × 3 m rock from (10.2, 10.2): it covers the middles of cells 10–12 both ways.
    g.rasterize_prop(&[v!(10.2, 10.2), v!(13.2, 10.2), v!(13.2, 13.2), v!(10.2, 13.2)], MAP_OBSTACLE, true);
    // 0.2 m thick, along x = 20 (between the centres at 19.5 and 20.5).
    g.rasterize_prop(&[v!(19.9, 10.0), v!(20.1, 10.0), v!(20.1, 30.0), v!(19.9, 30.0)], MAP_OBSTACLE, true);
    g.recompute();
    assert!(g.is_blocked((10, 10)) && g.is_blocked((12, 12)));
    assert!(!g.is_blocked((13, 13)), "only its edge reaches in");
    let m = mover(1, SMALL);
    let units = UnitTable::default();
    assert!(!g.is_line_passable(&m, &units, v!(15.5, 20.5), v!(25.5, 20.5), false, true), "walked through the wall");
    assert!(g.is_line_passable(&m, &units, v!(15.5, 5.5), v!(25.5, 5.5), false, true), "the wall reaches too far");
}

#[test]
fn structures_block_every_cell_their_box_reaches_into() {
    let mut g = grid(&[]);
    // A 2.2 m square centred on (10, 10) reaches into the four cells round that corner and the
    // ring beyond (it spans 8.9–11.1).
    g.set_obstacle(3, &Footprint { center: v!(10.0, 10.0), half_extents: Vec2n::splat(n(1.1)), angle: Angle::ZERO }, true);
    for c in [(8, 8), (9, 9), (10, 10), (11, 11), (8, 11)] {
        assert!(g.is_blocked(c), "{c:?}");
    }
    assert!(!g.is_blocked((12, 10)) && !g.is_blocked((7, 10)));
}

#[test]
fn a_goal_a_friend_holds_has_no_path_but_a_closest_one() {
    let mut g = grid(&[]);
    let mut units = UnitTable::default();
    units.insert(5, ally());
    g.update_goal(5, SMALL, v!(20.5, 20.5));
    let m = mover(1, SMALL);
    let (from, to) = (v!(2.5, 20.5), v!(20.5, 20.5));
    assert!(g.find_path(&m, &units, from, to).is_none(), "findPath won't take an ally's goal");
    let (_, end) = g.find_closest_path(&m, &units, from, to, false, Num::ZERO).expect("closest");
    assert!(end.distance(to) <= n(1.5) && end != to, "stops beside it, at {end:?}");
}

#[test]
fn infantry_move_through_infantry() {
    // `INFANTRY_MOVES_THROUGH_INFANTRY`: an idle soldier in a one-cell gap doesn't block another
    // soldier's path, but does block a vehicle's.
    let mut g = grid(&[(0..19, 20..21), (20..40, 20..21)]);
    let mut units = UnitTable::default();
    units.insert(5, UnitInfo { infantry: true, ..ally() });
    g.update_goal(5, SMALL, v!(19.5, 20.5));
    g.update_pos(5, SMALL, v!(19.5, 20.5));
    let (from, to) = (v!(19.5, 5.5), v!(19.5, 35.5));
    let soldier = Mover { infantry: true, ..mover(1, SMALL) };
    let path = g.find_path(&soldier, &units, from, to).expect("path");
    assert!(!path.blocked_by_ally, "walks through the soldier");
    assert!(g.find_path(&mover(2, SMALL), &units, from, to).expect("path").blocked_by_ally, "a vehicle squeezes past it");
}

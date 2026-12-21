//! Where placed meshes meet the ground: the convex outline of a prop's cross-sections just above
//! the terrain under it, so overhangs, canopies and the air around a rock face's slant don't count.

use std::collections::HashMap;

use bevy::math::{Vec2, Vec3};
use bevy::transform::components::Transform;

use crate::fb::Archive;
use crate::layout::Placement;

/// Ground outlines (convex, counter-clockwise, Bevy XZ) of `placements`, cut at `heights` above
/// `ground` (Bevy XZ to height). `keep` sees each placed mesh's size and says whether it counts;
/// placements whose mesh can't be read are left out.
pub fn ground_outlines(
    archive: &Archive,
    placements: &[&Placement],
    heights: &[f32],
    ground: impl Fn(f32, f32) -> f32 + Sync,
    keep: impl Fn(Vec3) -> bool + Sync,
) -> Vec<Vec<Vec2>> {
    let mut meshes: Vec<&str> = placements.iter().map(|p| p.mesh.as_str()).collect();
    meshes.sort_unstable();
    meshes.dedup();

    // Mesh resources can be megabytes (inline geometry), so read in parallel.
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get());
    let chunk = meshes.len().div_ceil(threads).max(1);
    let shapes: HashMap<&str, (Vec3, Vec3, Vec<[Vec3; 3]>)> = std::thread::scope(|scope| {
        let handles: Vec<_> = meshes
            .chunks(chunk)
            .map(|names| {
                scope.spawn(move || {
                    names
                        .iter()
                        .filter_map(|&n| {
                            let ((min, max), triangles) = crate::fbassets::mesh_shape(archive, n).ok()?;
                            Some((n, (min, max, triangles)))
                        })
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        handles.into_iter().flat_map(|h| h.join().unwrap_or_default()).collect()
    });

    let chunk = placements.len().div_ceil(threads).max(1);
    let (ground, keep) = (&ground, &keep);
    std::thread::scope(|scope| {
        let handles: Vec<_> = placements
            .chunks(chunk)
            .map(|batch| {
                let shapes = &shapes;
                scope.spawn(move || {
                    let mut out = Vec::new();
                    for p in batch {
                        let Some((min, max, triangles)) = shapes.get(p.mesh.as_str()) else { continue };
                        let t = &p.transform;
                        if !keep((*max - *min) * t.scale.abs()) {
                            continue;
                        }
                        let hull = prop_outline(triangles, t, heights, ground);
                        if hull.len() >= 3 {
                            out.push(hull);
                        }
                    }
                    out
                })
            })
            .collect();
        handles.into_iter().flat_map(|h| h.join().unwrap_or_default()).collect()
    })
}

/// Where a prop's mesh (`triangles` in model space, placed with `transform`) stands in the way:
/// the convex hull of its cross-sections at `heights` above `ground`. Empty or degenerate for a
/// prop that doesn't reach that high.
pub fn prop_outline(triangles: &[[Vec3; 3]], transform: &Transform, heights: &[f32], ground: impl Fn(f32, f32) -> f32) -> Vec<Vec2> {
    let mut points = Vec::new();
    for tri in triangles {
        let w = tri.map(|v| transform.transform_point(v));
        let floor = w.map(|v| ground(v.x, v.z));
        for &h in heights {
            let f = [0, 1, 2].map(|k| w[k].y - floor[k] - h);
            for (a, b) in [(0, 1), (1, 2), (2, 0)] {
                if (f[a] < 0.0) != (f[b] < 0.0) {
                    let q = w[a].lerp(w[b], f[a] / (f[a] - f[b]));
                    points.push(Vec2::new(q.x, q.z));
                }
            }
        }
    }
    convex_hull(points)
}

/// Convex hull, counter-clockwise (Andrew's monotone chain); fewer than three points come back
/// as they are.
fn convex_hull(mut points: Vec<Vec2>) -> Vec<Vec2> {
    points.sort_by(|a, b| a.x.total_cmp(&b.x).then(a.y.total_cmp(&b.y)));
    points.dedup();
    if points.len() < 3 {
        return points;
    }
    let cross = |o: Vec2, a: Vec2, b: Vec2| (a - o).perp_dot(b - o);
    let mut hull: Vec<Vec2> = Vec::with_capacity(points.len() * 2);
    for pass in 0..2 {
        let start = hull.len();
        let ordered: Box<dyn Iterator<Item = &Vec2>> = if pass == 0 { Box::new(points.iter()) } else { Box::new(points.iter().rev()) };
        for &p in ordered {
            while hull.len() >= start + 2 && cross(hull[hull.len() - 2], hull[hull.len() - 1], p) <= 0.0 {
                hull.pop();
            }
            hull.push(p);
        }
        hull.pop();
    }
    hull
}

#[cfg(test)]
mod tests {
    use bevy::math::Quat;

    use super::*;

    const SECTION_HEIGHTS: [f32; 2] = [0.5, 1.5];

    /// The 12 triangles of an axis-aligned box.
    fn cuboid(min: Vec3, max: Vec3) -> Vec<[Vec3; 3]> {
        let c = |i: usize| {
            Vec3::new(if i & 1 == 0 { min.x } else { max.x }, if i & 2 == 0 { min.y } else { max.y }, if i & 4 == 0 { min.z } else { max.z })
        };
        let faces = [[0, 1, 3, 2], [4, 5, 7, 6], [0, 1, 5, 4], [2, 3, 7, 6], [0, 2, 6, 4], [1, 3, 7, 5]];
        faces.iter().flat_map(|f| [[c(f[0]), c(f[1]), c(f[2])], [c(f[0]), c(f[2]), c(f[3])]]).collect()
    }

    fn area(outline: &[Vec2]) -> f32 {
        outline.iter().zip(outline.iter().cycle().skip(1)).map(|(a, b)| a.perp_dot(*b)).sum::<f32>() / 2.0
    }

    /// Point in a counter-clockwise convex polygon (boundary included).
    fn contains(outline: &[Vec2], p: Vec2) -> bool {
        outline.iter().zip(outline.iter().cycle().skip(1)).all(|(&a, &b)| (b - a).perp_dot(p - a) >= 0.0)
    }

    #[test]
    fn a_prop_blocks_where_it_meets_the_ground() {
        let outline = |triangles: &[[Vec3; 3]], t: &Transform, ground: f32| prop_outline(triangles, t, &SECTION_HEIGHTS, |_, _| ground);
        let placed = Transform::from_xyz(10.0, 5.0, 20.0).with_rotation(Quat::from_rotation_y(0.5));
        // A 4 × 3 m crate, 3 m tall: its whole base, turned with it.
        let crate_ = outline(&cuboid(Vec3::new(-2.0, 0.0, -1.5), Vec3::new(2.0, 3.0, 1.5)), &placed, 5.0);
        assert!((area(&crate_) - 12.0).abs() < 1e-3, "{crate_:?}");
        let centre = Vec2::new(10.0, 20.0);
        for (x, z) in [(-2.0, -1.5), (2.0, -1.5), (2.0, 1.5), (-2.0, 1.5)] {
            let corner = placed.transform_point(Vec3::new(x, 0.0, z));
            let corner = Vec2::new(corner.x, corner.z);
            assert!(contains(&crate_, corner.lerp(centre, 1e-3)), "misses the corner {corner}: {crate_:?}");
        }
        // A tree: a 1 m trunk under a 10 m crown from 4 m up. Only the trunk is in the way.
        let mut tree = cuboid(Vec3::new(-0.5, 0.0, -0.5), Vec3::new(0.5, 8.0, 0.5));
        tree.extend(cuboid(Vec3::new(-5.0, 4.0, -5.0), Vec3::new(5.0, 8.0, 5.0)));
        assert!((area(&outline(&tree, &placed, 5.0)) - 1.0).abs() < 1e-3);
        // A rock sunk into the ground up to 1 m below its top: what sticks out.
        let sunk = outline(&cuboid(Vec3::new(-3.0, -5.0, -3.0), Vec3::new(3.0, 1.0, 3.0)), &placed, 5.0);
        assert!((area(&sunk) - 36.0).abs() < 1e-3);
        // A slab 0.3 m high: drive over it.
        assert!(outline(&cuboid(Vec3::new(-3.0, 0.0, -3.0), Vec3::new(3.0, 0.3, 3.0)), &placed, 5.0).len() < 3);
        // A 4 m pyramid on a 4 m square base, its base buried 1 m: cut 1.5 and 2.5 m above the base,
        // the wider cut is 2.5 m across.
        let apex = Vec3::new(0.0, 4.0, 0.0);
        let base = [Vec3::new(-2.0, 0.0, -2.0), Vec3::new(2.0, 0.0, -2.0), Vec3::new(2.0, 0.0, 2.0), Vec3::new(-2.0, 0.0, 2.0)];
        let pyramid: Vec<[Vec3; 3]> = (0..4).map(|i| [base[i], base[(i + 1) % 4], apex]).collect();
        let buried = outline(&pyramid, &placed, 6.0);
        assert!((area(&buried) - 6.25).abs() < 1e-3, "{buried:?}");
    }
}

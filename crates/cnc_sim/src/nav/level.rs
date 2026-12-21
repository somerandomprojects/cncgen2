//! Where a level's terrain and props stand in a ground unit's way: the playable area, the slopes
//! too steep to drive, and the ground outlines of solid props.
//!
//! Building the grid reads the level's heightfield and the prop outlines `cnc_assets` cuts from
//! its meshes; they become the grid's fixed point once, at load.

use crate::num::{Num, Vec2n};

/// Point in a counter-clockwise convex polygon (boundary included).
pub(super) fn convex_contains(outline: &[Vec2n], p: Vec2n) -> bool {
    outline.iter().zip(outline.iter().cycle().skip(1)).all(|(&a, &b)| (b - a).perp_dot(p - a) >= Num::ZERO)
}

#[cfg(feature = "load")]
mod load {
    use anyhow::Result;
    use cnc_assets::level::{LevelScene, Placement};

    use super::super::{MAP_OBSTACLE, NavGrid, NavSettings};
    use crate::fb::Archive;
    use crate::num::{Num, Vec2n, Vec3n};

    impl NavGrid {
        /// Grid over the level's playable area with default settings.
        pub fn build(archive: &Archive, scene: &LevelScene) -> Result<NavGrid> {
            Self::build_with(archive, scene, &NavSettings::default())
        }

        pub fn build_with(archive: &Archive, scene: &LevelScene, settings: &NavSettings) -> Result<NavGrid> {
            let (origin, max) = playable(scene, settings.bounds_margin);
            let size = max - origin;
            let cell = settings.cell;
            let width = (size.x / cell).ceil_int().max(0) as usize;
            let height = (size.y / cell).ceil_int().max(0) as usize;
            let mut cliff = vec![false; width * height];
            // Terrain slope: central differences at each cell centre over one heightfield sample.
            let hf = &scene.heightfield;
            let step = Num::from_f32(hf.cell).max(cell);
            let half = step * Num::HALF;
            let height_at = |p: Vec2n| Num::from_f32(hf.height_at_bevy(p.x.to_f32(), p.y.to_f32()));
            for row in 0..height {
                for col in 0..width {
                    let p = origin + Vec2n::new(Num::from_int(col as i64) + Num::HALF, Num::from_int(row as i64) + Num::HALF) * cell;
                    let (dx, dz) = (Vec2n::new(half, Num::ZERO), Vec2n::new(Num::ZERO, half));
                    let rise = Vec2n::new(height_at(p + dx) - height_at(p - dx), height_at(p + dz) - height_at(p - dz));
                    if rise.length() / step > settings.max_slope {
                        cliff[row * width + col] = true;
                    }
                }
            }
            let mut grid = NavGrid::new(origin, cell, width, height, &cliff);
            for outline in obstacle_outlines(archive, scene, settings) {
                grid.rasterize_prop(&outline, MAP_OBSTACLE, true);
            }
            grid.recompute();
            Ok(grid)
        }
    }

    /// The level's playable area (see [`crate::SimLevel::playable_bounds`]), from the level as read.
    fn playable(scene: &LevelScene, margin: Num) -> (Vec2n, Vec2n) {
        let starts: Vec<Vec3n> = scene.start_positions.iter().map(|p| Vec3n::from_vec3(*p)).collect();
        crate::playable_rect(&scene.heightfield, &starts, &scene.landmarks, margin)
    }

    /// Art naming convention: `_cpc_` crushable prop and `_cf_` foliage are driven over; scatter
    /// and decal meshes are flat ground dressing.
    fn is_drivable_prop(mesh: &str) -> bool {
        let name = mesh.rsplit('/').next().unwrap_or(mesh);
        ["_cpc_", "_cf_", "scatter", "decal"].iter().any(|k| name.contains(k))
    }

    /// Heights above the ground, metres, where props are cut to find what stands in a unit's way:
    /// a tree's trunk rather than its crown, a rock face where it meets the ground.
    const SECTION_HEIGHTS: [Num; 2] = [Num::HALF, Num::ratio(3, 2)];

    /// Ground outlines (convex, Bevy XZ) of the level's solid props near the playable area: those
    /// not driven over, at least `min_obstacle_extent` across and `min_obstacle_height` tall.
    fn obstacle_outlines(archive: &Archive, scene: &LevelScene, s: &NavSettings) -> Vec<Vec<Vec2n>> {
        let (min, max) = playable(scene, s.bounds_margin);
        let reach = Vec2n::splat(Num::int(32));
        let (min, max) = (min - reach, max + reach);
        let near = |p: Vec2n| p.x >= min.x && p.y >= min.y && p.x <= max.x && p.y <= max.y;
        let placements: Vec<&Placement> =
            scene.placements.iter().filter(|p| !is_drivable_prop(&p.mesh) && near(Vec3n::from_vec3(p.transform.translation).xz())).collect();
        let hf = &scene.heightfield;
        let outlines = cnc_assets::outline::ground_outlines(
            archive,
            &placements,
            &SECTION_HEIGHTS.map(Num::to_f32),
            |x, z| hf.height_at_bevy(x, z),
            |size| {
                let size = Vec3n::from_vec3(size);
                size.x.max(size.z) >= s.min_obstacle_extent && size.y >= s.min_obstacle_height
            },
        );
        outlines.into_iter().map(|o| o.into_iter().map(Vec2n::from_vec2).collect()).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_convex_outline_holds_its_inside_and_boundary() {
        let v = |x: i32, y: i32| Vec2n::new(Num::int(x), Num::int(y));
        // A 4 × 3 box, counter-clockwise.
        let outline = [v(0, 0), v(4, 0), v(4, 3), v(0, 3)];
        assert!(convex_contains(&outline, v(2, 1)));
        assert!(convex_contains(&outline, v(0, 0)), "corners count");
        assert!(convex_contains(&outline, v(0, 2)), "edges count");
        assert!(!convex_contains(&outline, v(5, 1)));
        assert!(!convex_contains(&outline, Vec2n::new(Num::int(2), -Num::EPSILON)));
    }
}

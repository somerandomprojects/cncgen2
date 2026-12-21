//! A level's terrain heights, as the simulation and the drawing both read them.

#[cfg(feature = "render")]
use bevy::math::Vec3;
use bevy::math::{Rect, Vec2};

use crate::space;

/// Terrain heights over a square grid of game-space samples.
#[derive(Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct Heightfield {
    /// Game-space XZ corner of sample (0, 0).
    pub origin: Vec2,
    pub cell: f32,
    /// Samples per side.
    pub size: usize,
    /// Row-major by game Z, metres.
    pub heights: Vec<f32>,
}

impl Heightfield {
    pub(crate) fn at(&self, col: usize, row: usize) -> f32 {
        self.heights[row.min(self.size - 1) * self.size + col.min(self.size - 1)]
    }

    /// Bilinear height at a game-space XZ position.
    pub fn height_at(&self, x: f32, z: f32) -> f32 {
        let u = ((x - self.origin.x) / self.cell).clamp(0.0, (self.size - 1) as f32);
        let v = ((z - self.origin.y) / self.cell).clamp(0.0, (self.size - 1) as f32);
        let (c, r) = (u.floor() as usize, v.floor() as usize);
        let (fu, fv) = (u.fract(), v.fract());
        let top = self.at(c, r) * (1.0 - fu) + self.at(c + 1, r) * fu;
        let bottom = self.at(c, r + 1) * (1.0 - fu) + self.at(c + 1, r + 1) * fu;
        top * (1.0 - fv) + bottom * fv
    }

    /// Height at a Bevy-space XZ position.
    pub fn height_at_bevy(&self, x: f32, z: f32) -> f32 {
        let game = space::xz(Vec2::new(x, z));
        self.height_at(game.x, game.y)
    }

    /// The grid's area in Bevy XZ.
    pub fn bevy_rect(&self) -> Rect {
        Rect::from_corners(space::xz(self.origin), space::xz(self.origin + Vec2::splat(self.extent())))
    }

    /// The area around Bevy XZ `points`, grown by `margin` and clamped to the terrain; the whole
    /// terrain without points.
    pub fn bounds_around(&self, points: impl IntoIterator<Item = Vec2>, margin: f32) -> Rect {
        let terrain = self.bevy_rect();
        let mut points = points.into_iter();
        let Some(first) = points.next() else { return terrain };
        points.fold(Rect::from_corners(first, first), |r, p| r.union_point(p)).inflate(margin).intersect(terrain)
    }

    /// Game-space extent of the grid.
    pub fn extent(&self) -> f32 {
        self.cell * (self.size - 1) as f32
    }

    /// Unit surface normal in Bevy space from central differences.
    #[cfg(feature = "render")]
    pub(crate) fn normal_at(&self, col: usize, row: usize) -> Vec3 {
        let h = |c: isize, r: isize| self.at(c.max(0) as usize, r.max(0) as usize);
        let (c, r) = (col as isize, row as isize);
        let dx = (h(c + 1, r) - h(c - 1, r)) / (2.0 * self.cell);
        let dz = (h(c, r + 1) - h(c, r - 1)) / (2.0 * self.cell);
        space::vec3(Vec3::new(-dx, 1.0, -dz).normalize())
    }
}

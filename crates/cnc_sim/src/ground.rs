//! The terrain's heights as the simulation reads them: the level's heightfield converted to
//! [`Num`]s once, sampled bilinearly in fixed point.

use crate::heightfield::Heightfield;
use crate::num::{Num, Vec2n};

#[derive(Clone, Default)]
pub struct SimGround {
    /// Game-space XZ corner of sample (0, 0); Bevy XZ is its negation.
    origin: Vec2n,
    cell: Num,
    /// Samples per side.
    size: usize,
    /// Row-major by game Z, metres.
    heights: Vec<Num>,
}

impl SimGround {
    pub fn new(hf: &Heightfield) -> SimGround {
        SimGround {
            origin: Vec2n::from_vec2(hf.origin),
            cell: Num::from_f32(hf.cell),
            size: hf.size,
            heights: hf.heights.iter().map(|h| Num::from_f32(*h)).collect(),
        }
    }

    fn at(&self, col: usize, row: usize) -> Num {
        self.heights[row.min(self.size - 1) * self.size + col.min(self.size - 1)]
    }

    /// Bilinear height at a Bevy-space XZ position (0 off a level without terrain).
    pub fn height_at(&self, p: Vec2n) -> Num {
        if self.size == 0 {
            return Num::ZERO;
        }
        let game = -p;
        let max = Num::from_int(self.size as i64 - 1);
        let u = ((game.x - self.origin.x) / self.cell).clamp(Num::ZERO, max);
        let v = ((game.y - self.origin.y) / self.cell).clamp(Num::ZERO, max);
        let (c, r) = (u.floor_int() as usize, v.floor_int() as usize);
        let (fu, fv) = (u - u.floor(), v - v.floor());
        let top = self.at(c, r) * (Num::ONE - fu) + self.at(c + 1, r) * fu;
        let bottom = self.at(c, r + 1) * (Num::ONE - fu) + self.at(c + 1, r + 1) * fu;
        top * (Num::ONE - fv) + bottom * fv
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn heights_between_samples_are_bilinear() {
        // Game-space samples at (0,0)=0, (4,0)=4, (0,4)=8, (4,4)=12 metres.
        let hf = Heightfield { origin: Default::default(), cell: 4.0, size: 2, heights: vec![0.0, 4.0, 8.0, 12.0] };
        let g = SimGround::new(&hf);
        // Bevy XZ is game XZ negated.
        let at = |x: i32, z: i32| g.height_at(Vec2n::new(Num::int(-x), Num::int(-z)));
        assert_eq!(at(0, 0), Num::ZERO);
        assert_eq!(at(4, 4), Num::int(12));
        assert_eq!(at(2, 2), Num::int(6), "the middle averages the four");
        assert_eq!(at(1, 0), Num::ONE, "along x, a quarter of the way to 4");
        assert_eq!(at(0, 3), Num::int(6), "along z, three quarters of the way to 8");
        assert_eq!(at(-10, 50), Num::int(8), "clamped to the grid's edge");
        assert_eq!(at(40_000, 40_000), Num::int(12), "far off the map: the nearest corner");
        assert_eq!(at(-40_000, -40_000), Num::ZERO);
    }
}

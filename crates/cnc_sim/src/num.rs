//! The simulation's numbers: [`Num`], the vectors [`Vec2n`] and [`Vec3n`] and the yaw [`Angle`].
//! All the simulation's state and rules use these, so the same commands give bit-identical states
//! on any platform: `Num` is 32.32 fixed point (`fixed::types::I32F32`), and its `sqrt`, `atan2`
//! and `sin_cos` are integer algorithms (an integer square root and CORDIC), never the platform's
//! float library.
//!
//! Why 32.32: maps span about ±1 km and must be resolved below a millimetre; 32 fraction bits
//! resolve 2.3e-10 m and keep the per-tick products (speeds × 1/30 s, frictions of 0.85 per tick)
//! from losing precision over a match, while 32 integer bits hold ±2.1e9: squared distances up to
//! 46 km, credits, health and costs many times over. 48.16 would resolve only 15 µm, and a speed
//! × `DT` (an acceleration step of a few mm) would keep just 8 significant bits.
//!
//! The `float-sim` feature swaps the representation for `f32` behind the same API, so the fixed
//! and float simulations can be compared; that build is not deterministic across platforms.
//!
//! This module is the conversion boundary: the only place in the simulation that names `f32`
//! (see `clippy.toml`).
#![allow(clippy::disallowed_types)]

use std::fmt;
use std::ops::{Add, AddAssign, Div, DivAssign, Mul, MulAssign, Neg, Rem, Sub, SubAssign};

use bevy::math::{Vec2, Vec3};
use serde::{Deserialize, Serialize};

#[cfg(not(feature = "float-sim"))]
type Raw = fixed::types::I32F32;
#[cfg(feature = "float-sim")]
type Raw = f32;

/// A simulation number: 32.32 fixed point (or `f32` with `float-sim`).
#[derive(Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Num(Raw);

impl Num {
    pub const ZERO: Num = Num::int(0);
    pub const ONE: Num = Num::int(1);
    pub const HALF: Num = Num::ratio(1, 2);
    pub const TWO: Num = Num::int(2);
    #[cfg(not(feature = "float-sim"))]
    pub const PI: Num = Num(Raw::PI);
    #[cfg(feature = "float-sim")]
    pub const PI: Num = Num(std::f32::consts::PI);
    #[cfg(not(feature = "float-sim"))]
    pub const TAU: Num = Num(Raw::TAU);
    #[cfg(feature = "float-sim")]
    pub const TAU: Num = Num(std::f32::consts::TAU);
    #[cfg(not(feature = "float-sim"))]
    pub const FRAC_PI_2: Num = Num(Raw::FRAC_PI_2);
    #[cfg(feature = "float-sim")]
    pub const FRAC_PI_2: Num = Num(std::f32::consts::FRAC_PI_2);
    #[cfg(not(feature = "float-sim"))]
    pub const FRAC_PI_4: Num = Num(Raw::FRAC_PI_4);
    #[cfg(feature = "float-sim")]
    pub const FRAC_PI_4: Num = Num(std::f32::consts::FRAC_PI_4);
    #[cfg(not(feature = "float-sim"))]
    pub const MAX: Num = Num(Raw::MAX);
    #[cfg(feature = "float-sim")]
    pub const MAX: Num = Num(f32::MAX);
    #[cfg(not(feature = "float-sim"))]
    pub const MIN: Num = Num(Raw::MIN);
    #[cfg(feature = "float-sim")]
    pub const MIN: Num = Num(f32::MIN);
    /// The smallest step the representation resolves.
    #[cfg(not(feature = "float-sim"))]
    pub const EPSILON: Num = Num(Raw::DELTA);
    #[cfg(feature = "float-sim")]
    pub const EPSILON: Num = Num(f32::EPSILON);

    /// The whole number `n`.
    pub const fn int(n: i32) -> Num {
        #[cfg(not(feature = "float-sim"))]
        return Num(Raw::from_bits((n as i64) << 32));
        #[cfg(feature = "float-sim")]
        return Num(n as f32);
    }

    /// `n / d`, rounded toward zero to the representation: for constants (`Num::ratio(95, 100)`).
    pub const fn ratio(n: i64, d: i64) -> Num {
        #[cfg(not(feature = "float-sim"))]
        return Num(Raw::from_bits(((n as i128) << 32).wrapping_div(d as i128) as i64));
        #[cfg(feature = "float-sim")]
        return Num(n as f32 / d as f32);
    }

    /// A value from data or input (`f32`), converted exactly to the nearest representable number:
    /// the conversion is integer arithmetic on the float's bits, the same everywhere.
    /// Past the range it saturates; NaN is zero.
    pub fn from_f32(x: f32) -> Num {
        #[cfg(not(feature = "float-sim"))]
        return if x.is_nan() { Num::ZERO } else { Num(Raw::saturating_from_num(x)) };
        #[cfg(feature = "float-sim")]
        return Num(if x.is_nan() { 0.0 } else { x });
    }

    /// For the view and for logs; never read back into the simulation.
    pub fn to_f32(self) -> f32 {
        #[cfg(not(feature = "float-sim"))]
        return self.0.to_num::<f32>();
        #[cfg(feature = "float-sim")]
        return self.0;
    }

    pub fn from_int(n: i64) -> Num {
        #[cfg(not(feature = "float-sim"))]
        return Num(Raw::saturating_from_num(n));
        #[cfg(feature = "float-sim")]
        return Num(n as f32);
    }

    /// Rounded toward negative infinity.
    pub fn floor_int(self) -> i64 {
        #[cfg(not(feature = "float-sim"))]
        return self.0.to_bits() >> 32;
        #[cfg(feature = "float-sim")]
        return self.0.floor() as i64;
    }

    /// Rounded toward positive infinity.
    pub fn ceil_int(self) -> i64 {
        -(-self).floor_int()
    }

    /// Rounded to the nearest, halves away from zero.
    pub fn round_int(self) -> i64 {
        if self < Num::ZERO { -((-self) + Num::HALF).floor_int() } else { (self + Num::HALF).floor_int() }
    }

    /// The representation's bits, for hashing.
    pub fn to_bits(self) -> u64 {
        #[cfg(not(feature = "float-sim"))]
        return self.0.to_bits() as u64;
        #[cfg(feature = "float-sim")]
        return self.0.to_bits() as u64;
    }

    pub fn floor(self) -> Num {
        Num::from_int(self.floor_int())
    }

    pub fn ceil(self) -> Num {
        Num::from_int(self.ceil_int())
    }

    pub fn round(self) -> Num {
        Num::from_int(self.round_int())
    }

    pub fn abs(self) -> Num {
        if self < Num::ZERO { -self } else { self }
    }

    /// -1, 0 or 1.
    pub fn signum(self) -> Num {
        if self > Num::ZERO {
            Num::ONE
        } else if self < Num::ZERO {
            -Num::ONE
        } else {
            Num::ZERO
        }
    }

    pub fn min(self, other: Num) -> Num {
        if other < self { other } else { self }
    }

    pub fn max(self, other: Num) -> Num {
        if other > self { other } else { self }
    }

    pub fn clamp(self, lo: Num, hi: Num) -> Num {
        self.max(lo).min(hi)
    }

    /// The total order of the representation (fixed point is totally ordered; floats by
    /// `total_cmp`).
    pub fn total_cmp(&self, other: &Num) -> std::cmp::Ordering {
        #[cfg(not(feature = "float-sim"))]
        return self.0.cmp(&other.0);
        #[cfg(feature = "float-sim")]
        return self.0.total_cmp(&other.0);
    }

    /// Held at the ends past the range.
    pub fn powi(self, n: u32) -> Num {
        (0..n).fold(Num::ONE, |acc, _| acc.saturating_mul(self))
    }

    /// The square root of a non-negative number (0 for negative ones): the integer square root of
    /// the bits shifted by the fraction, exact to the last bit (rounded down).
    pub fn sqrt(self) -> Num {
        if self <= Num::ZERO {
            return Num::ZERO;
        }
        #[cfg(not(feature = "float-sim"))]
        return Num(Raw::from_bits(((self.0.to_bits() as u128) << 32).isqrt() as i64));
        #[cfg(feature = "float-sim")]
        return Num(self.0.sqrt());
    }

    /// Sine and cosine of an angle in radians: a quarter-wave table, interpolated (see
    /// [`trig`]). Exact at multiples of a quarter turn, so an unturned thing stays unturned.
    pub fn sin_cos(self) -> (Num, Num) {
        #[cfg(not(feature = "float-sim"))]
        return trig::sin_cos(self);
        #[cfg(feature = "float-sim")]
        {
            let (s, c) = self.0.sin_cos();
            (Num(s), Num(c))
        }
    }

    pub fn sin(self) -> Num {
        self.sin_cos().0
    }

    pub fn cos(self) -> Num {
        self.sin_cos().1
    }

    /// The angle of the point (`x`, `self`) from the +x axis, in (-π, π]: an arctangent table
    /// over one octant, interpolated (see [`trig`]).
    pub fn atan2(self, x: Num) -> Num {
        #[cfg(not(feature = "float-sim"))]
        return trig::atan2(self, x);
        #[cfg(feature = "float-sim")]
        return Num(self.0.atan2(x.0));
    }

    /// `self + (to - self) * t`.
    pub fn lerp(self, to: Num, t: Num) -> Num {
        self + (to - self) * t
    }

    /// `self * a + b`, with one rounding of the product (fixed point) or two (floats).
    pub fn mul_add(self, a: Num, b: Num) -> Num {
        self * a + b
    }

    /// `self + o`, held at [`Num::MAX`] or [`Num::MIN`] instead of overflowing.
    pub fn saturating_add(self, o: Num) -> Num {
        #[cfg(not(feature = "float-sim"))]
        return Num(self.0.saturating_add(o.0));
        #[cfg(feature = "float-sim")]
        return Num((self.0 + o.0).clamp(f32::MIN, f32::MAX));
    }

    /// `self - o`, held at [`Num::MAX`] or [`Num::MIN`] instead of overflowing.
    pub fn saturating_sub(self, o: Num) -> Num {
        #[cfg(not(feature = "float-sim"))]
        return Num(self.0.saturating_sub(o.0));
        #[cfg(feature = "float-sim")]
        return Num((self.0 - o.0).clamp(f32::MIN, f32::MAX));
    }

    /// `self * o`, held at [`Num::MAX`] or [`Num::MIN`] instead of overflowing.
    pub fn saturating_mul(self, o: Num) -> Num {
        #[cfg(not(feature = "float-sim"))]
        return Num(self.0.saturating_mul(o.0));
        #[cfg(feature = "float-sim")]
        return Num((self.0 * o.0).clamp(f32::MIN, f32::MAX));
    }

    /// `self + o`, or `None` past the range.
    pub fn checked_add(self, o: Num) -> Option<Num> {
        #[cfg(not(feature = "float-sim"))]
        return self.0.checked_add(o.0).map(Num);
        #[cfg(feature = "float-sim")]
        return Some(self.0 + o.0).filter(|x| x.is_finite()).map(Num);
    }

    /// `self * o`, or `None` past the range.
    pub fn checked_mul(self, o: Num) -> Option<Num> {
        #[cfg(not(feature = "float-sim"))]
        return self.0.checked_mul(o.0).map(Num);
        #[cfg(feature = "float-sim")]
        return Some(self.0 * o.0).filter(|x| x.is_finite()).map(Num);
    }

    /// `self * a / b` for a nonzero `b`, held at the ends: a product past the range (a fraction of
    /// a large amount) is kept exact through the division instead of overflowing. In range it is
    /// exactly `self * a / b`.
    pub fn mul_div(self, a: Num, b: Num) -> Num {
        if let Some(product) = self.checked_mul(a) {
            return product / b;
        }
        #[cfg(not(feature = "float-sim"))]
        {
            // Bits are value × 2³²: the product's bits carry 2⁶⁴, the quotient's 2³².
            let q = (self.0.to_bits() as i128 * a.0.to_bits() as i128) / b.0.to_bits() as i128;
            Num(Raw::from_bits(q.clamp(i64::MIN as i128, i64::MAX as i128) as i64))
        }
        #[cfg(feature = "float-sim")]
        return Num((self.0 * a.0 / b.0).clamp(f32::MIN, f32::MAX));
    }

    /// The length of the vector with components `parts` when their squares leave the range:
    /// the integer square root of the squared bits, summed in 128 bits; held at [`Num::MAX`].
    fn wide_length(parts: &[Num]) -> Num {
        #[cfg(not(feature = "float-sim"))]
        {
            let sum: u128 = parts.iter().map(|p| (p.0.to_bits() as i128).unsigned_abs().pow(2)).sum();
            Num(Raw::from_bits(sum.isqrt().min(i64::MAX as u128) as i64))
        }
        #[cfg(feature = "float-sim")]
        return Num(parts.iter().map(|p| p.0 * p.0).sum::<f32>().sqrt().min(f32::MAX));
    }

    /// `√(Σ parts²)`: the plain sum of squares while it fits, else [`Num::wide_length`].
    fn length_of(parts: &[Num]) -> Num {
        let squares = parts.iter().try_fold(Num::ZERO, |sum, p| sum.checked_add(p.checked_mul(*p)?));
        match squares {
            Some(sq) => sq.sqrt(),
            None => Num::wide_length(parts),
        }
    }

    /// Within `tol` of `o`.
    pub fn abs_diff_eq(self, o: Num, tol: Num) -> bool {
        (self - o).abs() <= tol
    }
}

impl fmt::Debug for Num {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(&self.to_f32(), f)
    }
}

impl fmt::Display for Num {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(&self.to_f32(), f)
    }
}

impl Eq for Num {}

impl PartialOrd for Num {
    fn partial_cmp(&self, other: &Num) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Num {
    fn cmp(&self, other: &Num) -> std::cmp::Ordering {
        self.total_cmp(other)
    }
}

impl std::hash::Hash for Num {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.to_bits().hash(state);
    }
}

macro_rules! num_op {
    ($trait:ident, $f:ident, $assign:ident, $af:ident, $op:tt) => {
        impl $trait for Num {
            type Output = Num;
            #[inline]
            fn $f(self, o: Num) -> Num {
                Num(self.0 $op o.0)
            }
        }
        impl $assign for Num {
            #[inline]
            fn $af(&mut self, o: Num) {
                self.0 = self.0 $op o.0;
            }
        }
    };
}
num_op!(Add, add, AddAssign, add_assign, +);
num_op!(Sub, sub, SubAssign, sub_assign, -);
num_op!(Mul, mul, MulAssign, mul_assign, *);
num_op!(Div, div, DivAssign, div_assign, /);

impl Rem for Num {
    type Output = Num;
    fn rem(self, o: Num) -> Num {
        Num(self.0 % o.0)
    }
}

impl Neg for Num {
    type Output = Num;
    fn neg(self) -> Num {
        Num(-self.0)
    }
}

impl std::iter::Sum for Num {
    fn sum<I: Iterator<Item = Num>>(iter: I) -> Num {
        iter.fold(Num::ZERO, |a, b| a + b)
    }
}

/// Table trigonometry for 32.32. CORDIC (the `cordic` crate, integer arithmetic) fills a
/// quarter-wave sine table and an octant arctangent table once; lookups interpolate linearly
/// between entries. The tables are integers computed by integer code, so every platform gets the
/// same bits. With 1024 steps the interpolation error is below 3e-7 (sine: h²/8, h = π/2048;
/// arctangent: 0.65·h²/8, h = 1/1024), about ten times faster than running CORDIC per call.
#[cfg(not(feature = "float-sim"))]
mod trig {
    use std::sync::OnceLock;

    use super::{Num, Raw};

    const STEPS: usize = 1024;
    const STEP_BITS: u32 = 10;

    struct Tables {
        /// sin(i/STEPS · π/2), raw 32.32 bits.
        sin: [i64; STEPS + 1],
        /// atan(i/STEPS), raw bits.
        atan: [i64; STEPS + 1],
    }

    fn tables() -> &'static Tables {
        static TABLES: OnceLock<Tables> = OnceLock::new();
        TABLES.get_or_init(|| {
            let mut t = Tables { sin: [0; STEPS + 1], atan: [0; STEPS + 1] };
            for i in 0..=STEPS {
                let a = Raw::FRAC_PI_2 * Raw::from_num(i as i64) / Raw::from_num(STEPS as i64);
                t.sin[i] = cordic::sin_cos(a).0.to_bits();
                t.atan[i] = cordic::atan2(Raw::from_num(i as i64), Raw::from_num(STEPS as i64)).to_bits();
            }
            // The ends exactly: sin 0 = 0, sin π/2 = 1, atan 0 = 0, atan 1 = π/4.
            t.sin[0] = 0;
            t.sin[STEPS] = Raw::ONE.to_bits();
            t.atan[0] = 0;
            t.atan[STEPS] = Raw::FRAC_PI_4.to_bits();
            t
        })
    }

    /// `table` at the fraction `f` of its range (raw 32.32 bits in [0, 1]), interpolated.
    fn lookup(table: &[i64; STEPS + 1], f: i64) -> i64 {
        let scaled = f << STEP_BITS;
        let i = (scaled >> 32) as usize;
        if i >= STEPS {
            return table[STEPS];
        }
        let rem = scaled & 0xffff_ffff;
        let (a, b) = (table[i], table[i + 1]);
        a + (((b - a) as i128 * rem as i128) >> 32) as i64
    }

    pub fn sin_cos(angle: Num) -> (Num, Num) {
        // Quarter turns, as 32.32: the integer part is the quadrant, the fraction the way into it.
        let turns = (angle % Num::TAU) * Num::ratio(2, 1) / Num::PI;
        let bits = turns.0.to_bits();
        let quadrant = (bits >> 32).rem_euclid(4);
        let f = bits & 0xffff_ffff;
        let t = tables();
        let s = lookup(&t.sin, f);
        let c = lookup(&t.sin, (1 << 32) - f);
        let n = |b: i64| Num(Raw::from_bits(b));
        match quadrant {
            0 => (n(s), n(c)),
            1 => (n(c), n(-s)),
            2 => (n(-s), n(-c)),
            _ => (n(-c), n(s)),
        }
    }

    pub fn atan2(y: Num, x: Num) -> Num {
        if y == Num::ZERO && x == Num::ZERO {
            return Num::ZERO;
        }
        let (ay, ax) = (y.abs(), x.abs());
        let t = tables();
        // The first octant's angle of the smaller over the larger, by a 64-by-64 division of the
        // bits (the ratio is in [0, 1], so it can't overflow).
        let ratio = |num: Num, den: Num| ((num.0.to_bits() as i128) << 32) / den.0.to_bits() as i128;
        let mut a = if ay <= ax {
            Num(Raw::from_bits(lookup(&t.atan, ratio(ay, ax) as i64)))
        } else {
            Num::FRAC_PI_2 - Num(Raw::from_bits(lookup(&t.atan, ratio(ax, ay) as i64)))
        };
        if x < Num::ZERO {
            a = Num::PI - a;
        }
        if y < Num::ZERO { -a } else { a }
    }
}

/// `n(x)`: a number from a constant or a data value written as `f32`.
pub fn n(x: f32) -> Num {
    Num::from_f32(x)
}

/// A yaw angle in radians, kept wrapped into (-π, π].
#[derive(Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, Debug)]
#[serde(transparent)]
pub struct Angle(pub Num);

impl Angle {
    pub const ZERO: Angle = Angle(Num::ZERO);

    /// `a` wrapped into (-π, π].
    pub fn wrap(a: Num) -> Angle {
        let mut d = a % Num::TAU;
        if d > Num::PI {
            d -= Num::TAU;
        } else if d <= -Num::PI {
            d += Num::TAU;
        }
        Angle(d)
    }

    pub fn radians(self) -> Num {
        self.0
    }

    /// `self - other`, wrapped: the shortest turn from `other` to `self`.
    pub fn diff(self, other: Angle) -> Num {
        Angle::wrap(self.0 - other.0).0
    }

    /// Turned by `by` radians.
    pub fn turned(self, by: Num) -> Angle {
        Angle::wrap(self.0 + by)
    }

    /// Turned toward `to` by at most `max` radians.
    pub fn toward(self, to: Angle, max: Num) -> Angle {
        let d = to.diff(self);
        self.turned(d.clamp(-max, max))
    }

    pub fn sin_cos(self) -> (Num, Num) {
        self.0.sin_cos()
    }
}

/// A point or direction on the ground.
#[derive(Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, Debug)]
pub struct Vec2n {
    pub x: Num,
    pub y: Num,
}

/// A point or direction in Bevy's axes (Y up).
#[derive(Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize, Debug)]
pub struct Vec3n {
    pub x: Num,
    pub y: Num,
    pub z: Num,
}

impl Vec2n {
    pub const ZERO: Vec2n = Vec2n { x: Num::ZERO, y: Num::ZERO };
    pub const X: Vec2n = Vec2n { x: Num::ONE, y: Num::ZERO };
    pub const Y: Vec2n = Vec2n { x: Num::ZERO, y: Num::ONE };

    pub const fn new(x: Num, y: Num) -> Vec2n {
        Vec2n { x, y }
    }

    pub fn splat(v: Num) -> Vec2n {
        Vec2n { x: v, y: v }
    }

    pub fn from_vec2(v: Vec2) -> Vec2n {
        Vec2n { x: n(v.x), y: n(v.y) }
    }

    pub fn to_vec2(self) -> Vec2 {
        Vec2::new(self.x.to_f32(), self.y.to_f32())
    }

    /// The unit vector at `angle` from +x: `(cos, sin)`.
    pub fn from_angle(angle: Num) -> Vec2n {
        let (s, c) = angle.sin_cos();
        Vec2n { x: c, y: s }
    }

    /// The angle from +x, in (-π, π].
    pub fn to_angle(self) -> Num {
        self.y.atan2(self.x)
    }

    /// Held at the ends past the range.
    pub fn dot(self, o: Vec2n) -> Num {
        self.x.saturating_mul(o.x).saturating_add(self.y.saturating_mul(o.y))
    }

    /// `self` turned a quarter turn counter-clockwise: `(-y, x)`.
    pub fn perp(self) -> Vec2n {
        Vec2n { x: -self.y, y: self.x }
    }

    /// Held at the ends past the range.
    pub fn perp_dot(self, o: Vec2n) -> Num {
        self.x.saturating_mul(o.y).saturating_sub(self.y.saturating_mul(o.x))
    }

    pub fn length_squared(self) -> Num {
        self.dot(self)
    }

    /// Right at any length: squares past the range are summed wide.
    pub fn length(self) -> Num {
        Num::length_of(&[self.x, self.y])
    }

    pub fn distance(self, o: Vec2n) -> Num {
        (self - o).length()
    }

    pub fn distance_squared(self, o: Vec2n) -> Num {
        (self - o).length_squared()
    }

    /// The unit vector along `self`, or `None` for a (near) zero vector.
    pub fn try_normalize(self) -> Option<Vec2n> {
        let len = self.length();
        (len > Num::EPSILON * Num::int(16)).then(|| self / len)
    }

    pub fn normalize_or_zero(self) -> Vec2n {
        self.try_normalize().unwrap_or(Vec2n::ZERO)
    }

    pub fn normalize_or(self, fallback: Vec2n) -> Vec2n {
        self.try_normalize().unwrap_or(fallback)
    }

    pub fn lerp(self, to: Vec2n, t: Num) -> Vec2n {
        self + (to - self) * t
    }

    pub fn abs(self) -> Vec2n {
        Vec2n { x: self.x.abs(), y: self.y.abs() }
    }

    pub fn min(self, o: Vec2n) -> Vec2n {
        Vec2n { x: self.x.min(o.x), y: self.y.min(o.y) }
    }

    pub fn max(self, o: Vec2n) -> Vec2n {
        Vec2n { x: self.x.max(o.x), y: self.y.max(o.y) }
    }

    pub fn clamp(self, lo: Vec2n, hi: Vec2n) -> Vec2n {
        self.max(lo).min(hi)
    }

    pub fn max_element(self) -> Num {
        self.x.max(self.y)
    }

    /// Each component within `tol` of `o`'s.
    pub fn abs_diff_eq(self, o: Vec2n, tol: Num) -> bool {
        self.x.abs_diff_eq(o.x, tol) && self.y.abs_diff_eq(o.y, tol)
    }

    /// No longer than `max`.
    pub fn clamp_length_max(self, max: Num) -> Vec2n {
        let len = self.length();
        if len > max && len > Num::ZERO { self * (max / len) } else { self }
    }

    /// `self` turned by `angle` (counter-clockwise from +x toward +y).
    pub fn rotate(self, angle: Num) -> Vec2n {
        let (s, c) = angle.sin_cos();
        Vec2n { x: self.x * c - self.y * s, y: self.x * s + self.y * c }
    }

    /// On the ground at height `y`: `(x, y, self.y)`.
    pub fn extend_xz(self, y: Num) -> Vec3n {
        Vec3n { x: self.x, y, z: self.y }
    }
}

impl Vec3n {
    pub const ZERO: Vec3n = Vec3n { x: Num::ZERO, y: Num::ZERO, z: Num::ZERO };
    pub const X: Vec3n = Vec3n { x: Num::ONE, y: Num::ZERO, z: Num::ZERO };
    pub const Y: Vec3n = Vec3n { x: Num::ZERO, y: Num::ONE, z: Num::ZERO };
    pub const Z: Vec3n = Vec3n { x: Num::ZERO, y: Num::ZERO, z: Num::ONE };

    pub const fn new(x: Num, y: Num, z: Num) -> Vec3n {
        Vec3n { x, y, z }
    }

    pub fn from_vec3(v: Vec3) -> Vec3n {
        Vec3n { x: n(v.x), y: n(v.y), z: n(v.z) }
    }

    pub fn to_vec3(self) -> Vec3 {
        Vec3::new(self.x.to_f32(), self.y.to_f32(), self.z.to_f32())
    }

    /// The ground point under it: `(x, z)`.
    pub fn xz(self) -> Vec2n {
        Vec2n { x: self.x, y: self.z }
    }

    pub fn with_y(self, y: Num) -> Vec3n {
        Vec3n { y, ..self }
    }

    /// Held at the ends past the range.
    pub fn dot(self, o: Vec3n) -> Num {
        self.x.saturating_mul(o.x).saturating_add(self.y.saturating_mul(o.y)).saturating_add(self.z.saturating_mul(o.z))
    }

    pub fn length_squared(self) -> Num {
        self.dot(self)
    }

    /// Right at any length: squares past the range are summed wide.
    pub fn length(self) -> Num {
        Num::length_of(&[self.x, self.y, self.z])
    }

    pub fn distance(self, o: Vec3n) -> Num {
        (self - o).length()
    }

    pub fn distance_squared(self, o: Vec3n) -> Num {
        (self - o).length_squared()
    }

    pub fn try_normalize(self) -> Option<Vec3n> {
        let len = self.length();
        (len > Num::EPSILON * Num::int(16)).then(|| self / len)
    }

    pub fn normalize_or_zero(self) -> Vec3n {
        self.try_normalize().unwrap_or(Vec3n::ZERO)
    }

    pub fn normalize_or(self, fallback: Vec3n) -> Vec3n {
        self.try_normalize().unwrap_or(fallback)
    }

    pub fn cross(self, o: Vec3n) -> Vec3n {
        Vec3n { x: self.y * o.z - self.z * o.y, y: self.z * o.x - self.x * o.z, z: self.x * o.y - self.y * o.x }
    }

    pub fn lerp(self, to: Vec3n, t: Num) -> Vec3n {
        self + (to - self) * t
    }

    /// Each component within `tol` of `o`'s.
    pub fn abs_diff_eq(self, o: Vec3n, tol: Num) -> bool {
        self.x.abs_diff_eq(o.x, tol) && self.y.abs_diff_eq(o.y, tol) && self.z.abs_diff_eq(o.z, tol)
    }
}

macro_rules! vec_ops {
    ($v:ident { $($c:ident),+ }) => {
        impl Add for $v {
            type Output = $v;
            fn add(self, o: $v) -> $v { $v { $($c: self.$c + o.$c),+ } }
        }
        impl Sub for $v {
            type Output = $v;
            fn sub(self, o: $v) -> $v { $v { $($c: self.$c - o.$c),+ } }
        }
        impl Mul<Num> for $v {
            type Output = $v;
            fn mul(self, k: Num) -> $v { $v { $($c: self.$c * k),+ } }
        }
        impl Div<Num> for $v {
            type Output = $v;
            fn div(self, k: Num) -> $v { $v { $($c: self.$c / k),+ } }
        }
        impl Neg for $v {
            type Output = $v;
            fn neg(self) -> $v { $v { $($c: -self.$c),+ } }
        }
        impl AddAssign for $v {
            fn add_assign(&mut self, o: $v) { $(self.$c += o.$c;)+ }
        }
        impl SubAssign for $v {
            fn sub_assign(&mut self, o: $v) { $(self.$c -= o.$c;)+ }
        }
        impl MulAssign<Num> for $v {
            fn mul_assign(&mut self, k: Num) { $(self.$c *= k;)+ }
        }
        impl std::iter::Sum for $v {
            fn sum<I: Iterator<Item = $v>>(iter: I) -> $v { iter.fold($v::ZERO, |a, b| a + b) }
        }
    };
}
vec_ops!(Vec2n { x, y });
vec_ops!(Vec3n { x, y, z });

#[cfg(test)]
mod tests {
    use super::*;

    /// Within `tol` of `b`, give or take the `f32` the value is read out as.
    fn close(a: Num, b: f64, tol: f64) -> bool {
        (a.to_f32() as f64 - b).abs() <= tol + b.abs() * f32::EPSILON as f64
    }

    #[test]
    fn square_roots_of_known_values() {
        for (x, root) in [(0.0, 0.0), (1.0, 1.0), (4.0, 2.0), (2.0, std::f64::consts::SQRT_2), (1e6, 1e3), (0.25, 0.5), (2e9, 44_721.359_549_995_8)] {
            let r = Num::from_f32(x as f32).sqrt();
            // 32.32: the root of an exact input is good to the last bit of the fraction.
            assert!(close(r, root, 1e-6 * root.max(1.0)), "sqrt({x}) = {r:?}, want {root}");
        }
        assert_eq!(Num::int(-4).sqrt(), Num::ZERO);
        #[cfg(not(feature = "float-sim"))]
        assert_eq!(Num::int(9).sqrt(), Num::int(3), "perfect squares are exact");
    }

    #[test]
    fn sines_and_cosines_of_known_angles() {
        use std::f64::consts::{FRAC_PI_2, FRAC_PI_3, FRAC_PI_4, FRAC_PI_6, PI};
        let s3 = 3f64.sqrt() / 2.0;
        let h2 = 2f64.sqrt() / 2.0;
        for (a, sin, cos) in [
            (0.0, 0.0, 1.0),
            (FRAC_PI_6, 0.5, s3),
            (FRAC_PI_4, h2, h2),
            (FRAC_PI_3, s3, 0.5),
            (FRAC_PI_2, 1.0, 0.0),
            (PI, 0.0, -1.0),
            (-FRAC_PI_2, -1.0, 0.0),
            (3.0 * FRAC_PI_4, h2, -h2),
            (-3.0 * FRAC_PI_4, -h2, -h2),
            // Past a full turn, wrapped.
            (2.0 * PI + FRAC_PI_6, 0.5, s3),
            (-2.0 * PI - FRAC_PI_3, -s3, 0.5),
        ] {
            let (s, c) = Num::from_f32(a as f32).sin_cos();
            // The angle itself is an f32 constant here, good to about 1e-7.
            assert!(close(s, sin, 2e-6) && close(c, cos, 2e-6), "sin_cos({a}) = ({s:?}, {c:?}), want ({sin}, {cos})");
        }
    }

    #[test]
    fn atan2_of_known_points() {
        use std::f64::consts::{FRAC_PI_2, FRAC_PI_4, FRAC_PI_6, PI};
        for (y, x, angle) in [
            (0.0, 1.0, 0.0),
            (1.0, 1.0, FRAC_PI_4),
            (1.0, 0.0, FRAC_PI_2),
            (1.0, -1.0, 3.0 * FRAC_PI_4),
            (0.0, -1.0, PI),
            (-1.0, -1.0, -3.0 * FRAC_PI_4),
            (-1.0, 0.0, -FRAC_PI_2),
            (0.5, 0.866_025_403_784_438_6, FRAC_PI_6),
            // Far apart on a big map, and a hair apart.
            (900.0, 900.0, FRAC_PI_4),
            (-1200.0, 1200.0, -FRAC_PI_4),
            (0.001, 0.001, FRAC_PI_4),
        ] {
            let a = Num::from_f32(y as f32).atan2(Num::from_f32(x as f32));
            assert!(close(a, angle, 2e-6), "atan2({y}, {x}) = {a:?}, want {angle}");
        }
        assert_eq!(Num::ZERO.atan2(Num::ZERO), Num::ZERO);
    }

    #[test]
    fn steep_directions_have_their_angle() {
        use std::f64::consts::FRAC_PI_2;
        // A hair off a quarter turn, either side, and on a long way off: no overflow, the answer.
        for (y, x, angle) in [(1, 1, FRAC_PI_2), (1, -1, FRAC_PI_2), (-1, 1, -FRAC_PI_2), (-1, -1, -FRAC_PI_2)] {
            let a = Num::int(y).atan2(Num::EPSILON * Num::int(x));
            assert!(close(a, angle, 2e-6), "atan2({y}, {x} ulp) = {a:?}");
        }
        let far = Num::int(30_000).atan2(Num::EPSILON);
        // The steepest a unit vector gets short of the axis: 0.992 against 3 ulps.
        let steep = Num::ratio(992, 1000).atan2(Num::EPSILON * Num::int(3));
        assert!(close(steep, FRAC_PI_2, 2e-6), "{steep:?}");
        assert!(close(far, FRAC_PI_2, 2e-6), "{far:?}");
        assert!(Num::int(1).atan2(Num::EPSILON) <= Num::FRAC_PI_2 && Num::int(1).atan2(-Num::EPSILON) >= Num::FRAC_PI_2);
    }

    #[test]
    fn no_turn_is_exact() {
        assert_eq!(Num::ZERO.sin_cos(), (Num::ZERO, Num::ONE));
    }

    #[test]
    fn angles_wrap_into_a_half_turn_either_way() {
        let pi = Num::PI;
        assert_eq!(Angle::wrap(pi).0, pi, "π stays");
        assert!(close(Angle::wrap(-pi).0, std::f64::consts::PI, 1e-6), "-π is π");
        assert!(close(Angle::wrap(Num::int(4)).0, 4.0 - std::f64::consts::TAU, 1e-6));
        assert!(close(Angle::wrap(Num::int(-4)).0, std::f64::consts::TAU - 4.0, 1e-6));
        assert!(close(Angle::wrap(Num::int(100)).0, 100.0 - 32.0 * std::f64::consts::PI, 1e-5));
        // Facing just left of -x turning to just right of it: the short way, through π.
        let (a, b) = (Angle::wrap(Num::ratio(31, 10)), Angle::wrap(-Num::ratio(31, 10)));
        assert!(close(b.diff(a), std::f64::consts::TAU - 6.2, 1e-6), "{:?}", b.diff(a));
        let turned = a.toward(b, Num::ratio(1, 10));
        assert!(turned.0 > Num::ratio(31, 10) || turned.0 < Num::ZERO, "turns through π, not back through 0: {turned:?}");
    }

    #[test]
    fn the_format_holds_the_games_ranges() {
        // Corner to corner of a 2 km square map (twice the largest): the squared distance fits.
        let a = Vec2n::new(Num::int(-1000), Num::int(-1000));
        let b = Vec2n::new(Num::int(1000), Num::int(1000));
        assert!(close(a.distance(b), 2000.0 * std::f64::consts::SQRT_2, 1e-4), "{:?}", a.distance(b));
        // A million credits, and their tenth, exactly.
        let credits = Num::from_int(1_000_000);
        assert_eq!((credits / Num::int(10)).round_int(), 100_000);
        assert_eq!((credits * Num::int(2)).round_int(), 2_000_000);
        // A millimetre and a micrometre are told apart from nothing.
        assert!(Num::ratio(1, 1_000_000) > Num::ZERO);
        assert_eq!(Num::ratio(1, 1000) + Num::ratio(1, 1000), Num::ratio(2, 1000));
    }

    #[test]
    fn cross_products_are_right_handed() {
        assert_eq!(Vec3n::X.cross(Vec3n::Y), Vec3n::Z);
        assert_eq!(Vec3n::Y.cross(Vec3n::Z), Vec3n::X);
        assert_eq!(Vec3n::Z.cross(Vec3n::X), Vec3n::Y);
        let (a, b) = (Vec3n::new(Num::int(1), Num::int(2), Num::int(3)), Vec3n::new(Num::int(-4), Num::int(5), Num::int(6)));
        assert_eq!(a.cross(b), Vec3n::new(Num::int(-3), Num::int(-18), Num::int(13)));
    }

    #[test]
    fn squared_distances_in_space() {
        let (a, b) = (Vec3n::new(Num::int(1), Num::int(2), Num::int(3)), Vec3n::new(Num::int(4), Num::int(-2), Num::int(15)));
        assert_eq!(a.distance_squared(b), Num::int(169));
        assert_eq!(a.distance(b), Num::int(13));
    }

    #[test]
    fn saturating_arithmetic_holds_at_the_ends() {
        // 2^40 is past fixed point's range (floats hold it).
        #[cfg(not(feature = "float-sim"))]
        {
            let big = Num::int(1 << 20);
            assert_eq!(big.saturating_mul(big), Num::MAX);
            assert_eq!(big.saturating_mul(-big), Num::MIN);
        }
        assert_eq!(Num::MAX.saturating_add(Num::ONE), Num::MAX);
        assert_eq!(Num::MIN.saturating_add(-Num::ONE), Num::MIN);
        // In range, the plain results.
        assert_eq!(Num::int(300).saturating_mul(Num::int(-7)), Num::int(-2100));
        assert_eq!(Num::int(300).saturating_add(Num::int(-7)), Num::int(293));
    }

    #[test]
    fn closeness_is_per_component() {
        let tol = Num::ratio(1, 100);
        assert!(Num::ONE.abs_diff_eq(Num::ONE + tol, tol));
        assert!(!Num::ONE.abs_diff_eq(Num::ONE - tol - Num::EPSILON, tol));
        let a = Vec3n::new(Num::ONE, Num::TWO, Num::ZERO);
        assert!(a.abs_diff_eq(Vec3n::new(Num::ONE - tol, Num::TWO + tol, tol), tol));
        assert!(!a.abs_diff_eq(Vec3n::new(Num::ONE, Num::TWO, tol * Num::TWO), tol), "z off");
        assert!(!a.abs_diff_eq(Vec3n::new(Num::ONE, Num::TWO + tol * Num::TWO, Num::ZERO), tol), "y off");
        assert!(!a.abs_diff_eq(Vec3n::new(Num::ONE + tol * Num::TWO, Num::TWO, Num::ZERO), tol), "x off");
        assert!(!a.xz().abs_diff_eq(Vec2n::new(Num::ONE, tol * Num::TWO), tol), "y off");
        assert!(!a.xz().abs_diff_eq(Vec2n::new(Num::ONE + tol * Num::TWO, Num::ZERO), tol), "x off");
        assert!(a.xz().abs_diff_eq(Vec2n::new(Num::ONE + tol, -tol), tol));
    }

    #[test]
    fn far_apart_points_have_their_distance() {
        // 80 km apart on each axis: the squares are past the range, the distance is not.
        let (a, b) = (Vec2n::splat(Num::int(-40_000)), Vec2n::splat(Num::int(40_000)));
        assert!(close(a.distance(b), 80_000.0 * std::f64::consts::SQRT_2, 1e-3), "{:?}", a.distance(b));
        let (a3, b3) =
            (Vec3n::new(Num::int(-40_000), Num::int(-40_000), Num::int(-40_000)), Vec3n::new(Num::int(40_000), Num::int(40_000), Num::int(40_000)));
        assert!(close(a3.distance(b3), 80_000.0 * 3f64.sqrt(), 1e-3), "{:?}", a3.distance(b3));
        #[cfg(not(feature = "float-sim"))]
        {
            assert_eq!(a.distance_squared(b), Num::MAX, "the square saturates");
            assert_eq!(a3.distance_squared(b3), Num::MAX);
            assert_eq!(a.perp_dot(-b.perp()), Num::MAX);
            assert_eq!(Vec2n::splat(Num::MAX).length(), Num::MAX, "held at the top");
        }
        // Near ones are as before, to the bit.
        let p = Vec2n::new(Num::int(3), Num::int(4));
        assert_eq!(p.length(), Num::int(5));
        assert_eq!(Vec3n::new(Num::int(2), Num::int(3), Num::int(6)).length(), Num::int(7));
    }

    #[test]
    fn a_vector_too_short_to_point_has_no_direction() {
        let tiny = Num::from_f32(1e-9);
        assert!(tiny > Num::ZERO);
        assert_eq!(Vec2n::new(tiny, -tiny).try_normalize(), None);
        assert_eq!(Vec2n::new(tiny, tiny).normalize_or_zero(), Vec2n::ZERO);
        assert_eq!(Vec3n::new(tiny, tiny, tiny).try_normalize(), None);
        assert!(Vec2n::new(Num::ratio(1, 1000), Num::ZERO).try_normalize().is_some(), "a millimetre points");
    }

    #[test]
    fn data_past_the_range_saturates() {
        assert_eq!(Num::from_f32(f32::NAN), Num::ZERO);
        assert_eq!(Num::from_f32(1.5), Num::ratio(3, 2));
        #[cfg(not(feature = "float-sim"))]
        {
            assert_eq!(Num::from_f32(f32::INFINITY), Num::MAX);
            assert_eq!(Num::from_f32(f32::NEG_INFINITY), Num::MIN);
            assert_eq!(Num::from_f32(1e30), Num::MAX);
            assert_eq!(Num::from_f32(-1e30), Num::MIN);
            assert_eq!(Num::from_int(i64::MAX), Num::MAX);
            assert_eq!(Num::from_int(i64::MIN), Num::MIN);
            assert_eq!(Num::int(1000).powi(4), Num::MAX);
            assert_eq!(Num::int(-2000).powi(3), Num::MIN);
        }
        assert_eq!(Num::int(-10).powi(3), Num::int(-1000));
    }

    #[test]
    fn a_fraction_of_a_large_amount_stays_exact() {
        let billion = Num::int(1_000_000_000);
        assert_eq!(billion.mul_div(Num::int(7), Num::int(10)), Num::int(700_000_000));
        assert_eq!((-billion).mul_div(Num::int(3), Num::int(4)), Num::int(-750_000_000));
        assert_eq!(Num::int(6).mul_div(Num::int(5), Num::int(3)), Num::int(10), "in range: the plain product");
        #[cfg(not(feature = "float-sim"))]
        {
            assert_eq!(Num::MAX.mul_div(Num::int(3), Num::TWO), Num::MAX);
            assert_eq!(Num::MAX.mul_div(Num::int(-3), Num::TWO), Num::MIN);
            assert_eq!(Num::MAX.saturating_sub(-Num::ONE), Num::MAX);
            assert_eq!(Num::MIN.saturating_sub(Num::ONE), Num::MIN);
            assert_eq!(Num::MAX.checked_add(Num::EPSILON), None);
            assert_eq!(billion.checked_mul(Num::int(3)), None);
        }
        assert_eq!(Num::int(5).saturating_sub(Num::int(7)), -Num::TWO);
        assert_eq!(Num::int(5).checked_mul(Num::int(7)), Some(Num::int(35)));
        assert_eq!(Num::int(5).checked_add(Num::int(7)), Some(Num::int(12)));
    }

    #[test]
    fn rounding_to_whole_numbers() {
        assert_eq!(Num::ratio(5, 2).round_int(), 3);
        assert_eq!(Num::ratio(-5, 2).round_int(), -3);
        assert_eq!(Num::ratio(-1, 2).floor_int(), -1);
        assert_eq!(Num::ratio(-1, 2).ceil_int(), 0);
        assert_eq!(Num::ratio(7, 2).ceil_int(), 4);
    }
}

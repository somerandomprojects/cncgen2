//! [`Pose`]: where a simulated thing stands and how it is turned, the simulation's own spatial
//! state in [`Num`]s. The rules read and move poses, never a `Transform`; the view draws each pose
//! as a `Transform` and blends between ticks.
//!
//! Like `num`, this module is a conversion boundary: it turns transforms from data and input into
//! poses, and poses into transforms for the view.
#![allow(clippy::disallowed_types)]

use bevy::prelude::*;
use serde::{Deserialize, Serialize};

use crate::num::{Angle, Num, Vec2n, Vec3n};

/// A simulated thing's place and orientation: yaw about +Y (Bevy's: 0 faces -Z), then pitch about
/// its X and roll about its Z, as Bevy's `EulerRot::YXZ`. Most things only turn about Y; aircraft
/// pitch and bank, props stand tilted on the ground.
#[derive(Component, Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[require(Transform)]
pub struct Pose {
    pub pos: Vec3n,
    pub yaw: Angle,
    pub pitch: Angle,
    pub roll: Angle,
}

impl Pose {
    pub fn at(pos: Vec3n) -> Pose {
        Pose { pos, ..default() }
    }

    pub fn with_yaw(self, yaw: Angle) -> Pose {
        Pose { yaw, ..self }
    }

    /// The pose of a transform from data or input (its scale is the view's business).
    pub fn from_transform(tf: &Transform) -> Pose {
        let (yaw, pitch, roll) = tf.rotation.to_euler(EulerRot::YXZ);
        Pose {
            pos: Vec3n::from_vec3(tf.translation),
            yaw: Angle::wrap(Num::from_f32(yaw)),
            pitch: Angle::wrap(Num::from_f32(pitch)),
            roll: Angle::wrap(Num::from_f32(roll)),
        }
    }

    /// For the view: the transform this pose is drawn with, at `scale`.
    pub fn to_transform(&self, scale: Vec3) -> Transform {
        Transform { translation: self.pos.to_vec3(), rotation: self.rotation(), scale }
    }

    /// For the view.
    pub fn rotation(&self) -> Quat {
        Quat::from_euler(EulerRot::YXZ, self.yaw.0.to_f32(), self.pitch.0.to_f32(), self.roll.0.to_f32())
    }

    /// Where it faces on the ground: its local -Z turned by the yaw.
    pub fn forward_xz(&self) -> Vec2n {
        let (s, c) = self.yaw.sin_cos();
        Vec2n::new(-s, -c)
    }

    /// A point in its own frame (turned by the yaw only), in the world.
    pub fn local_to_world(&self, local: Vec3n) -> Vec3n {
        self.pos + rotate_y(local, self.yaw)
    }
}

/// A turn as the images of the unit axes (a rotation matrix's columns): for turns about any axis,
/// read back as a pose's angles.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Basis {
    pub x: Vec3n,
    pub y: Vec3n,
    pub z: Vec3n,
}

impl Basis {
    /// A pose's turn: yaw about Y, then pitch about X, then roll about Z (`EulerRot::YXZ`).
    pub fn of(pose: &Pose) -> Basis {
        let (sa, ca) = pose.yaw.sin_cos();
        let (sb, cb) = pose.pitch.sin_cos();
        let (sc, cc) = pose.roll.sin_cos();
        Basis {
            x: Vec3n::new(ca * cc + sa * sb * sc, cb * sc, ca * sb * sc - sa * cc),
            y: Vec3n::new(sa * sb * cc - ca * sc, cb * cc, sa * sc + ca * sb * cc),
            z: Vec3n::new(sa * cb, -sb, ca * cb),
        }
    }

    /// A right-handed turn by `angle` about the unit vector `axis`.
    pub fn about(axis: Vec3n, angle: Num) -> Basis {
        let (s, c) = angle.sin_cos();
        let turn = |v: Vec3n| v * c + axis.cross(v) * s + axis * (axis.dot(v) * (Num::ONE - c));
        Basis { x: turn(Vec3n::X), y: turn(Vec3n::Y), z: turn(Vec3n::Z) }
    }

    /// The turn taking -Z onto `dir` with Y toward `up`, as Bevy's `Transform::looking_to`.
    pub fn looking_to(dir: Vec3n, up: Vec3n) -> Basis {
        let back = -dir.normalize_or_zero();
        let right = up.cross(back).normalize_or_zero();
        Basis { x: right, y: back.cross(right), z: back }
    }

    pub fn apply(&self, v: Vec3n) -> Vec3n {
        self.x * v.x + self.y * v.y + self.z * v.z
    }

    /// `self` after `first`.
    pub fn after(&self, first: &Basis) -> Basis {
        Basis { x: self.apply(first.x), y: self.apply(first.y), z: self.apply(first.z) }
    }

    /// The opposite turn.
    pub fn inverse(&self) -> Basis {
        let (x, y, z) = (self.x, self.y, self.z);
        Basis { x: Vec3n::new(x.x, y.x, z.x), y: Vec3n::new(x.y, y.y, z.y), z: Vec3n::new(x.z, y.z, z.z) }
    }

    /// A pose at `pos` turned by this.
    pub fn pose_at(&self, pos: Vec3n) -> Pose {
        // Pitched straight up or down, yaw and roll turn about the same axis: all of it is yaw.
        let level = self.x.y * self.x.y + self.y.y * self.y.y;
        let pitch = Angle::wrap((-self.z.y).atan2(level.sqrt()));
        let (yaw, roll) = if level < Num::ratio(1, 1_000_000) {
            ((-self.x.z).atan2(self.x.x), Num::ZERO)
        } else {
            (self.z.x.atan2(self.z.z), self.x.y.atan2(self.y.y))
        };
        Pose { pos, yaw: Angle::wrap(yaw), pitch, roll: Angle::wrap(roll) }
    }
}

/// `v` turned by `yaw` about +Y, as Bevy's `Quat::from_rotation_y(yaw) * v`.
pub fn rotate_y(v: Vec3n, yaw: Angle) -> Vec3n {
    let (s, c) = yaw.sin_cos();
    Vec3n::new(v.x * c + v.z * s, v.y, v.z * c - v.x * s)
}

/// The yaw (Bevy's, about +Y) that faces `dir` on the ground: the turn taking -Z onto it.
pub fn yaw_facing(dir: Vec2n) -> Angle {
    Angle::wrap((-dir.x).atan2(-dir.y))
}

/// The yaw and pitch that face `dir`, as Bevy's `looking_to(dir, Y)`.
pub fn yaw_pitch_facing(dir: Vec3n) -> (Angle, Angle) {
    let flat = dir.xz().length();
    (yaw_facing(dir.xz()), Angle::wrap(dir.y.atan2(flat)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: Vec3, b: Vec3) -> bool {
        a.abs_diff_eq(b, 1e-5)
    }

    #[test]
    fn a_pose_turns_points_as_the_transform_it_is_drawn_with() {
        for yaw in [0.0f32, 0.7, -2.0, 3.1] {
            let tf = Transform::from_xyz(5.0, 1.0, -3.0).with_rotation(Quat::from_rotation_y(yaw));
            let pose = Pose::from_transform(&tf);
            let local = Vec3::new(1.0, 2.0, -4.0);
            assert!(close(pose.local_to_world(Vec3n::from_vec3(local)).to_vec3(), tf.transform_point(local)), "yaw {yaw}");
            assert!(close(pose.forward_xz().extend_xz(Num::ZERO).to_vec3(), tf.forward().as_vec3()), "yaw {yaw}");
            assert!(pose.rotation().abs_diff_eq(tf.rotation, 1e-5));
        }
    }

    fn close_quat(a: Quat, b: Quat) -> bool {
        a.abs_diff_eq(b, 1e-5) || a.abs_diff_eq(-b, 1e-5)
    }

    #[test]
    fn a_basis_turns_as_the_pose_and_reads_back_its_angles() {
        for (yaw, pitch, roll) in [(0.0f32, 0.0f32, 0.0f32), (0.7, 0.3, -0.2), (-2.0, -1.1, 0.9), (3.1, 0.5, 2.5)] {
            let q = Quat::from_euler(EulerRot::YXZ, yaw, pitch, roll);
            let pose = Pose::from_transform(&Transform::from_rotation(q));
            let basis = Basis::of(&pose);
            for v in [Vec3::X, Vec3::Y, Vec3::Z, Vec3::new(1.0, -2.0, 3.0)] {
                assert!(close(basis.apply(Vec3n::from_vec3(v)).to_vec3(), q * v), "{yaw} {pitch} {roll}: {v}");
                assert!(close(basis.inverse().apply(Vec3n::from_vec3(v)).to_vec3(), q.inverse() * v));
            }
            let back = basis.pose_at(Vec3n::ZERO);
            assert!(close_quat(back.rotation(), q), "{yaw} {pitch} {roll}: {back:?}");
        }
        // Straight up or down, yaw and roll are one turn.
        for pitch in [std::f32::consts::FRAC_PI_2, -std::f32::consts::FRAC_PI_2] {
            let q = Quat::from_euler(EulerRot::YXZ, 0.8, pitch, 0.0);
            let back = Basis::of(&Pose::from_transform(&Transform::from_rotation(q))).pose_at(Vec3n::ZERO);
            assert!(close_quat(back.rotation(), q), "{pitch}: {back:?}");
        }
    }

    #[test]
    fn turns_about_an_axis_and_looking_along_a_direction() {
        let axis = Vec3::new(1.0, 2.0, -2.0) / 3.0;
        let q = Quat::from_axis_angle(axis, 1.2);
        let first = Quat::from_rotation_y(0.4);
        let turned =
            Basis::about(Vec3n::from_vec3(axis), Num::from_f32(1.2)).after(&Basis::of(&Pose::from_transform(&Transform::from_rotation(first))));
        assert!(close_quat(turned.pose_at(Vec3n::ZERO).rotation(), q * first));
        for (dir, up) in [(Vec3::new(1.0, -0.5, 2.0), Vec3::Y), (Vec3::new(0.0, 1.0, 0.0), Vec3::Z), (Vec3::new(0.0, -3.0, 0.0), Vec3::Z)] {
            let want = Transform::IDENTITY.looking_to(dir, up).rotation;
            let got = Basis::looking_to(Vec3n::from_vec3(dir), Vec3n::from_vec3(up)).pose_at(Vec3n::ZERO);
            assert!(close_quat(got.rotation(), want), "{dir}: {got:?}");
        }
    }

    #[test]
    fn facing_a_direction() {
        for dir in [Vec3::X, Vec3::NEG_X, Vec3::Z, Vec3::NEG_Z, Vec3::new(1.0, 0.0, 1.0).normalize()] {
            let yaw = yaw_facing(Vec3n::from_vec3(dir).xz());
            let tf = Transform::from_rotation(Quat::from_rotation_y(yaw.0.to_f32()));
            assert!(close(tf.forward().as_vec3(), dir), "{dir}");
        }
        let (yaw, pitch) = yaw_pitch_facing(Vec3n::from_vec3(Vec3::new(0.0, 1.0, -1.0)));
        assert!(yaw.0.abs() < Num::ratio(1, 100_000) && (pitch.0 - Num::FRAC_PI_4).abs() < Num::ratio(1, 100_000));
    }
}

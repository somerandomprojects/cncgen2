//! Frostbite → Bevy coordinates: the one place the conversion lives.
//!
//! Both are right-handed with +Y up. The game's renderer looks down its view −Z with +X to the
//! right of the screen, as Bevy's does (captured `viewMatrix`/`projMatrix` of the in-game camera,
//! culling with counter-clockwise front faces), so the data needs no mirroring. The game's models
//! face +Z, though, and Bevy's `Transform::forward` is −Z; a half turn about +Y lines the two up:
//! a game position `(x, y, z)` is Bevy `(-x, y, -z)`. A proper rotation keeps handedness and
//! triangle winding, and since it is its own inverse every function here also converts back.
//!
//! Model-local data (vertices, bones, mount points, offsets) converts the same way as world data,
//! so a game transform `M` becomes `H·M·H` (`H` the half turn). Per-axis scales are unchanged.
//! View space is the same in both engines, so a camera keeps its frame: a game camera looks
//! against its `forward`, along its converted frame's +Z.

use bevy::math::{Mat4, Quat, Vec2, Vec3, Vec4};

use crate::ebx::Value;

/// A game point or direction in Bevy space (and back).
pub fn vec3(v: Vec3) -> Vec3 {
    Vec3::new(-v.x, v.y, -v.z)
}

/// [`vec3`] of raw components.
pub fn array(v: [f32; 3]) -> Vec3 {
    vec3(Vec3::from(v))
}

/// A game ground position `(x, z)` in Bevy `(x, z)` (and back).
pub fn xz(v: Vec2) -> Vec2 {
    -v
}

/// A game rotation in Bevy space: the axis turns with the space, the angle stays.
pub fn quat(q: Quat) -> Quat {
    Quat::from_xyzw(-q.x, q.y, -q.z, q.w)
}

const HALF_TURN: Mat4 = Mat4::from_cols(Vec4::NEG_X, Vec4::Y, Vec4::NEG_Z, Vec4::W);

/// A game affine transform (column vectors) in Bevy space.
pub fn mat4(m: Mat4) -> Mat4 {
    HALF_TURN * m * HALF_TURN
}

/// Frostbite `LinearTransform` (row vectors `p · M`, rows right, up, forward, trans) in Bevy space.
pub fn linear_transform(right: Vec3, up: Vec3, forward: Vec3, trans: Vec3) -> Mat4 {
    mat4(Mat4::from_cols(right.extend(0.0), up.extend(0.0), forward.extend(0.0), trans.extend(1.0)))
}

/// An EBX `LinearTransform` value in Bevy space.
pub fn ebx_transform(v: &Value) -> Option<Mat4> {
    let vec = |name: &str| -> Option<Vec3> {
        let f = v.field(name)?;
        Some(Vec3::new(f.field("x")?.as_f32()?, f.field("y")?.as_f32()?, f.field("z")?.as_f32()?))
    };
    Some(linear_transform(vec("right")?, vec("up")?, vec("forward")?, vec("trans")?))
}

/// The horizontal unit vector the game means by a heading in degrees: about +Y, 0 at +Z (sun
/// azimuth, wind direction, panorama longitude), in Bevy space.
pub fn heading(degrees: f32) -> Vec3 {
    let a = degrees.to_radians();
    vec3(Vec3::new(a.sin(), 0.0, a.cos()))
}

/// A game direction from a heading and an elevation above the horizon, both in degrees, in
/// Bevy space.
pub fn direction(heading_degrees: f32, elevation_degrees: f32) -> Vec3 {
    let e = elevation_degrees.to_radians();
    (heading(heading_degrees) * e.cos() + Vec3::Y * e.sin()).normalize()
}

/// A game rotation given as Euler angles in degrees (yaw about Y, then pitch about X, then roll
/// about Z, like `Quat::from_euler(EulerRot::YXZ, ..)`), in Bevy space.
pub fn euler_yxz(yaw: f32, pitch: f32, roll: f32) -> Quat {
    quat(Quat::from_euler(bevy::math::EulerRot::YXZ, yaw.to_radians(), pitch.to_radians(), roll.to_radians()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rotations_keep_their_handedness() {
        let q = Quat::from_euler(bevy::math::EulerRot::YXZ, 0.7, -0.3, 0.2);
        let m = Mat4::from_rotation_translation(q, Vec3::new(3.0, 4.0, 5.0));
        let converted = mat4(m);
        assert!(converted.determinant() > 0.0);
        assert!(Mat4::from_rotation_translation(quat(q), vec3(Vec3::new(3.0, 4.0, 5.0))).abs_diff_eq(converted, 1e-5));
        // A point carried by the game transform lands where the converted transform carries the
        // converted point.
        let p = Vec3::new(-1.0, 2.0, 0.5);
        assert!(vec3(m.transform_point3(p)).abs_diff_eq(converted.transform_point3(vec3(p)), 1e-5));
        // Model forward (+Z in the game) is Bevy's forward (−Z).
        assert!(vec3(Vec3::Z).abs_diff_eq(Vec3::NEG_Z, 0.0));
    }

    #[test]
    fn the_captured_sun_direction_comes_from_its_heading_and_elevation() {
        // KapuKai: `SunRotationX` 195 (heading), `SunRotationY` 12.5 (elevation); the capture's
        // `g_lightDir` is (-0.252684, 0.21644, -0.94303) in game space.
        let ours = direction(195.0, 12.5);
        assert!(vec3(ours).abs_diff_eq(Vec3::new(-0.252684, 0.21644, -0.94303), 2e-3), "{}", vec3(ours));
    }
}

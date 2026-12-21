//! Frostbite's destructible trees (`VegetationTreeEntityData`, the BF3 tree system): a skinned
//! mesh on a small bone hierarchy that the engine bends on the CPU. Its shaders have no wind of
//! their own (the palms draw with the generic prop shaders; `windParams` exists only in the
//! terrain mesh-scatter shaders), so all of a tree's motion is its bones: the stem chain bends
//! toward the wind, each bone further than the last, and the branches (fronds) swing on top.
//! Hit hard enough, the stem breaks and the tree falls.
//!
//! The data gives the relative strengths (`WindStem`, `WindBranch`, the stiffnesses); the
//! engine's scale from them to an angle isn't in the data. [`BEND_PER_UNIT`] is chosen so a
//! palm's crown moves a few decimetres in the default wind (strength 2) and its fronds swing
//! some ten degrees.

use bevy::math::{Quat, Vec2, Vec3};
use bevy::transform::components::Transform;

use crate::ebx::Value;
use crate::space;

/// Radians of bend per unit of wind strength × `Wind*` ÷ stiffness.
pub const BEND_PER_UNIT: f32 = 0.012;
/// `PartsTimeToLive` is milliseconds; a fallen tree stays at least this long, s…
const MIN_TIME_TO_LIVE: f32 = 2.0;
/// …and at most this long.
const MAX_TIME_TO_LIVE: f32 = 30.0;

/// A decoded `VegetationTreeEntityData`.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct VegetationTree {
    /// `Hierarchy`: each bone's parent.
    pub parents: Vec<Option<usize>>,
    /// `BasePoseTransforms`: each bone relative to its parent, Bevy space. The mesh's blend
    /// indices address these bones.
    pub base_pose: Vec<Transform>,
    pub stem_hitpoints: f32,
    pub branch_hitpoints: f32,
    /// `StemPhysicsWidth`, m.
    pub stem_width: f32,
    pub stem_stiffness: f32,
    /// How much less stiff the stem's top is than its base (0: uniform, 1: no stiffness at the top).
    pub stem_stiffness_spread: f32,
    /// `StemStiffnessInherit`: how much of its parent's bend a stem bone carries. Every tree in
    /// the data has 1, which is what a bone hierarchy does by itself.
    pub stem_stiffness_inherit: f32,
    pub branch_stiffness: f32,
    pub wind_stem: f32,
    pub wind_branch: f32,
    pub wind_micro: f32,
    pub use_impact_threshold: bool,
    pub impact_threshold: f32,
    pub collision_impact_multiplier: f32,
    /// `FallDirectionStart..FallDirectionEnd`, degrees: game headings in the tree's frame.
    pub fall_direction: (f32, f32),
    /// `PartsTimeToLive`, ms.
    pub parts_time_to_live_ms: f32,
    pub tree_fall_effect: Option<String>,
    pub ground_impact_effect: Option<String>,
    pub stem_rip_effect: Option<String>,
    /// Only the client simulates it (the plain palms); the `_skn` variants are networked.
    pub client_side_only: bool,
}

/// What a bone of the tree does in the wind.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum BoneRole {
    /// The rig's roots (`Reference`, `AITrajectory`) and bones off the tree (`Trajectory`).
    Fixed,
    /// `k`-th bone of the stem chain from the base, of `n`.
    Stem {
        k: usize,
        n: usize,
    },
    Branch,
}

impl VegetationTree {
    /// Decodes a `VegetationTreeEntityData`; `import` names the asset an import points at.
    pub fn decode(v: &Value, import: impl Fn(&Value) -> Option<String>) -> Option<VegetationTree> {
        let f = |name: &str| v.field(name).and_then(Value::as_f32).unwrap_or(0.0);
        let on = |name: &str| v.field(name).and_then(Value::as_bool).unwrap_or(false);
        let parents: Vec<Option<usize>> = v.field("Hierarchy")?.items().iter().map(|p| p.as_i64().and_then(|p| usize::try_from(p).ok())).collect();
        let base_pose: Vec<Transform> =
            v.field("BasePoseTransforms")?.items().iter().map(|t| space::ebx_transform(t).map(Transform::from_matrix)).collect::<Option<_>>()?;
        if parents.len() != base_pose.len() || parents.iter().enumerate().any(|(i, p)| p.is_some_and(|p| p >= i)) {
            return None;
        }
        let effect = |name: &str| v.field(name).and_then(&import);
        Some(VegetationTree {
            parents,
            base_pose,
            stem_hitpoints: f("StemHitpoints"),
            branch_hitpoints: f("BranchHitpoints"),
            stem_width: f("StemPhysicsWidth"),
            stem_stiffness: f("StemStiffness"),
            stem_stiffness_spread: f("StemStiffnessSpread"),
            stem_stiffness_inherit: f("StemStiffnessInherit"),
            branch_stiffness: f("BranchStiffness"),
            wind_stem: f("WindStem"),
            wind_branch: f("WindBranch"),
            wind_micro: f("WindMicroVariationMultiplier"),
            use_impact_threshold: on("UseImpactThreshold"),
            impact_threshold: f("ImpactThreshold"),
            collision_impact_multiplier: f("CollisionImpactMultiplier"),
            fall_direction: (f("FallDirectionStart"), f("FallDirectionEnd")),
            parts_time_to_live_ms: f("PartsTimeToLive"),
            tree_fall_effect: effect("TreeFallEffect"),
            ground_impact_effect: effect("GroundImpactEffect"),
            stem_rip_effect: effect("StemRipEffect"),
            client_side_only: on("ClientSideOnly"),
        })
    }

    /// The data names no bones, so roles come from the hierarchy: branches are the leaves of a
    /// bone with several children (the fronds), the stem is the chain below them, and the
    /// rig's root and its children (`Reference`, `AITrajectory`, `Trajectory`) hold still.
    pub fn bone_roles(&self) -> Vec<BoneRole> {
        let n = self.parents.len();
        let children = |b: usize| self.parents.iter().filter(|p| **p == Some(b)).count();
        let depth = |mut b: usize| {
            let mut d = 0;
            while let Some(p) = self.parents[b] {
                b = p;
                d += 1;
            }
            d
        };
        let branch: Vec<bool> = (0..n).map(|b| children(b) == 0 && self.parents[b].is_some_and(|p| children(p) > 1)).collect();
        let mut stem = vec![false; n];
        for b in (0..n).filter(|&b| branch[b]) {
            let mut at = self.parents[b];
            while let Some(p) = at {
                if depth(p) >= 2 {
                    stem[p] = true;
                }
                at = self.parents[p];
            }
        }
        let chain: Vec<usize> = {
            let mut s: Vec<usize> = (0..n).filter(|&b| stem[b]).collect();
            s.sort_by_key(|&b| depth(b));
            s
        };
        (0..n)
            .map(|b| match chain.iter().position(|&s| s == b) {
                Some(k) => BoneRole::Stem { k, n: chain.len() },
                None if branch[b] => BoneRole::Branch,
                None => BoneRole::Fixed,
            })
            .collect()
    }

    /// Stiffness of the `k`-th of `n` stem bones: `StemStiffness` at the base, less by
    /// `StemStiffnessSpread` at the top.
    pub fn stem_stiffness_at(&self, k: usize, n: usize) -> f32 {
        let along = if n > 1 { k as f32 / (n - 1) as f32 } else { 0.0 };
        (self.stem_stiffness * (1.0 - self.stem_stiffness_spread * along)).max(1e-3)
    }

    /// Each bone's bend in the wind, a rotation to apply on top of its base pose (in its
    /// parent's frame). `toward` is the horizontal direction the wind blows in the tree's frame,
    /// `strength` the wind's; `gust` (0..1) the wind's current share of its strength and `swing`
    /// (-1..1) the branches' current swing.
    pub fn wind_bend(&self, roles: &[BoneRole], toward: Vec2, strength: f32, gust: f32, swing: impl Fn(usize) -> f32) -> Vec<Quat> {
        let toward = Vec3::new(toward.x, 0.0, toward.y).normalize_or_zero();
        let axis = Vec3::Y.cross(toward).normalize_or_zero();
        let side = toward;
        roles
            .iter()
            .enumerate()
            .map(|(b, role)| match *role {
                BoneRole::Fixed => Quat::IDENTITY,
                BoneRole::Stem { k, n } => {
                    Quat::from_axis_angle(axis, BEND_PER_UNIT * strength * self.wind_stem / self.stem_stiffness_at(k, n) * gust)
                }
                BoneRole::Branch => {
                    let amplitude = BEND_PER_UNIT * strength * self.wind_branch / self.branch_stiffness.max(1e-3);
                    let s = swing(b);
                    // Fronds lift and drop along the wind and twist a little across it.
                    Quat::from_axis_angle(axis, amplitude * (0.5 * gust + 0.5 * s)) * Quat::from_axis_angle(side, amplitude * 0.3 * s)
                }
            })
            .collect()
    }

    /// Model-space transform of every bone with the given extra rotations applied.
    pub fn model_pose(&self, bend: &[Quat]) -> Vec<bevy::math::Affine3A> {
        let mut out: Vec<bevy::math::Affine3A> = Vec::with_capacity(self.parents.len());
        for (b, base) in self.base_pose.iter().enumerate() {
            let local = Transform { rotation: bend.get(b).copied().unwrap_or(Quat::IDENTITY) * base.rotation, ..*base }.compute_affine();
            out.push(match self.parents[b] {
                Some(p) => out[p] * local,
                None => local,
            });
        }
        out
    }

    /// The slowest collision that breaks the stem, m/s: any, unless the tree uses its threshold
    /// (`UseImpactThreshold`), when the impact (speed × `CollisionImpactMultiplier`) must reach
    /// `ImpactThreshold`.
    pub fn breaking_speed(&self) -> f32 {
        if self.use_impact_threshold { self.impact_threshold / self.collision_impact_multiplier.max(1e-3) } else { 0.0 }
    }

    /// Direction (tree frame, Bevy space, horizontal unit vector) the tree falls in: away from
    /// what broke it, kept within `FallDirectionStart..End`; with nothing to fall away from, the
    /// middle of that range.
    pub fn fall_direction(&self, away: Option<Vec2>) -> Vec3 {
        let (start, end) = self.fall_direction;
        let span = (end - start).rem_euclid(360.0);
        let full = (end - start).abs() >= 360.0;
        let heading = match away.filter(|a| a.length_squared() > 1e-6) {
            Some(a) => {
                // Bevy (x, z) to the game heading (0 at game +Z, 90 at game +X).
                let g = space::xz(a);
                let wanted = g.x.atan2(g.y).to_degrees().rem_euclid(360.0);
                if full || (wanted - start).rem_euclid(360.0) <= span {
                    wanted
                } else {
                    let to_start = angle_between(wanted, start);
                    let to_end = angle_between(wanted, end);
                    if to_start <= to_end { start } else { end }
                }
            }
            None => start + span * 0.5,
        };
        space::heading(heading)
    }

    /// How long a fallen tree's parts stay, s: `PartsTimeToLive`, kept between a couple of
    /// seconds and half a minute.
    pub fn parts_time_to_live(&self) -> f32 {
        (self.parts_time_to_live_ms / 1000.0).clamp(MIN_TIME_TO_LIVE, MAX_TIME_TO_LIVE)
    }

    /// Height of the stem's top above the tree's base, m.
    pub fn height(&self) -> f32 {
        let pose = self.model_pose(&[]);
        let roles = self.bone_roles();
        let stem_top = (0..pose.len()).filter(|&b| matches!(roles[b], BoneRole::Stem { .. })).map(|b| pose[b].translation.y).fold(0.0, f32::max);
        if stem_top > 0.0 { stem_top } else { pose.iter().map(|m| m.translation.y).fold(0.0, f32::max) }
    }
}

/// Rate of the wind's gusts, rad/s per unit of `WindVariationRateMultiplier`: the scatter
/// shader's (`wind.wesl`), so trees and scatter lean together.
const GUST_RATE: f32 = 0.6;
/// Rate of the branches' swing, rad/s per unit of `WindVariationRateMultiplier`.
const SWING_RATE: f32 = 2.2;

/// Share (0.2..1) of the wind's strength blowing at `time` on a tree whose phase is `phase`.
pub fn gust(time: f32, rate: f32, phase: f32) -> f32 {
    0.6 + 0.4 * (time * GUST_RATE * rate + phase).sin()
}

/// Swing (-1..1) of branch `bone` at `time`; each branch is out of step with the others.
pub fn swing(time: f32, rate: f32, phase: f32, bone: usize) -> f32 {
    (time * SWING_RATE * rate + phase + bone as f32 * 1.7).sin()
}

/// Unsigned difference of two headings, degrees.
fn angle_between(a: f32, b: f32) -> f32 {
    let d = (a - b).rem_euclid(360.0);
    d.min(360.0 - d)
}

/// A falling rod pivoting on its base: tilt `theta` (radians from upright) and its rate after
/// `dt` seconds under gravity, for a tree `height` metres tall.
pub fn fall_step(theta: f32, omega: f32, height: f32, dt: f32) -> (f32, f32) {
    const G: f32 = 9.81;
    let alpha = 1.5 * G / height.max(0.5) * theta.sin();
    let omega = omega + alpha * dt;
    (theta + omega * dt, omega)
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::math::Vec3Swizzles;

    fn lt(t: [f32; 3]) -> Value {
        let v = |x: f32, y: f32, z: f32| {
            Value::Struct(vec![("x".into(), Value::Float(x.into())), ("y".into(), Value::Float(y.into())), ("z".into(), Value::Float(z.into()))])
        };
        Value::Struct(vec![
            ("right".into(), v(1.0, 0.0, 0.0)),
            ("up".into(), v(0.0, 1.0, 0.0)),
            ("forward".into(), v(0.0, 0.0, 1.0)),
            ("trans".into(), v(t[0], t[1], t[2])),
        ])
    }

    /// `_rts/art/civilian/africa/afri_cf_trees/afri_cf_tree_palm_01`'s `VegetationTreeEntityData`
    /// (bone rotations left out: all but one are identity).
    fn palm_01() -> Value {
        let num = |x: f64| Value::Float(x);
        let hierarchy = [-1, 0, 1, 2, 3, 4, 5, 5, 5, 5, 5, 1, 11];
        let poses = [
            [0.0, 0.0, 0.0],
            [0.0, 0.0, 0.0],
            [0.0, 0.0, 0.0],
            [0.2125, 2.6994, -0.3103],
            [-0.0051, 0.1117, -0.0103],
            [-0.2984, 2.1364, -0.1016],
            [-1.1096, 1.4627, -2.1590],
            [-1.0741, 1.0741, 2.0406],
            [-2.2831, 1.1964, 0.4654],
            [1.1528, 1.8432, 0.9693],
            [1.8145, 1.8432, -0.8436],
            [0.0, 0.0, 0.0],
            [0.4745, 0.0, 0.0],
        ];
        Value::Struct(vec![
            ("$type".into(), Value::String(Some("VegetationTreeEntityData".into()))),
            ("Hierarchy".into(), Value::Array(hierarchy.iter().map(|&p| Value::Int(p)).collect())),
            ("BasePoseTransforms".into(), Value::Array(poses.iter().map(|&t| lt(t)).collect())),
            ("ClientSideOnly".into(), Value::Bool(true)),
            ("StemPhysicsWidth".into(), num(0.1)),
            ("StemHitpoints".into(), num(100.0)),
            ("BranchHitpoints".into(), num(100.0)),
            ("StemStiffness".into(), num(3.0)),
            ("StemStiffnessSpread".into(), num(0.5)),
            ("StemStiffnessInherit".into(), num(1.0)),
            ("BranchStiffness".into(), num(2.0)),
            ("WindStem".into(), num(2.0)),
            ("WindBranch".into(), num(5.0)),
            ("UseImpactThreshold".into(), Value::Bool(false)),
            ("ImpactThreshold".into(), num(50.0)),
            ("CollisionImpactMultiplier".into(), num(1.0)),
            ("WindMicroVariationMultiplier".into(), num(0.0)),
            ("FallDirectionStart".into(), num(0.0)),
            ("FallDirectionEnd".into(), num(360.0)),
            ("PartsTimeToLive".into(), num(10000.0)),
            ("TreeFallEffect".into(), Value::Null),
            ("GroundImpactEffect".into(), Value::Import(3)),
        ])
    }

    fn palm() -> VegetationTree {
        VegetationTree::decode(&palm_01(), |v| matches!(v, Value::Import(3)).then(|| "fx/ground_hit".to_owned())).unwrap()
    }

    #[test]
    fn decodes_the_palm() {
        let t = palm();
        assert_eq!(t.parents.len(), 13);
        assert_eq!(t.parents[0], None);
        assert_eq!(t.parents[6], Some(5));
        assert_eq!(t.stem_hitpoints, 100.0);
        assert_eq!((t.stem_stiffness, t.stem_stiffness_spread, t.branch_stiffness), (3.0, 0.5, 2.0));
        assert_eq!((t.wind_stem, t.wind_branch), (2.0, 5.0));
        assert_eq!(t.fall_direction, (0.0, 360.0));
        assert_eq!(t.parts_time_to_live(), 10.0);
        assert!(t.client_side_only && !t.use_impact_threshold);
        assert_eq!(t.tree_fall_effect, None);
        assert_eq!(t.ground_impact_effect.as_deref(), Some("fx/ground_hit"));
        // Stem02 sits 2.7 m up the stem; game (x, z) are negated in Bevy space.
        let stem02 = t.base_pose[3].translation;
        assert!((stem02 - Vec3::new(-0.2125, 2.6994, 0.3103)).length() < 1e-4, "{stem02}");
        // Stem_end, the top of the stem, is 4.95 m up.
        assert!((t.height() - 4.9475).abs() < 0.01, "{}", t.height());
    }

    #[test]
    fn a_hierarchy_out_of_order_is_rejected() {
        let mut v = palm_01();
        let Value::Struct(fields) = &mut v else { unreachable!() };
        fields[1].1 = Value::Array([-1, 2, 0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10].iter().map(|&p| Value::Int(p)).collect());
        assert!(VegetationTree::decode(&v, |_| None).is_none());
    }

    #[test]
    fn the_palms_stem_is_stem01_to_stem_end_and_its_fronds_are_branches() {
        let roles = palm().bone_roles();
        // Reference, AITrajectory, Stem01, Stem02, break1, Stem_end, Branch_Upper_01..05, Trajectory, TrajectoryEnd.
        let stem = |k| BoneRole::Stem { k, n: 4 };
        assert_eq!(
            roles,
            [
                BoneRole::Fixed,
                BoneRole::Fixed,
                stem(0),
                stem(1),
                stem(2),
                stem(3),
                BoneRole::Branch,
                BoneRole::Branch,
                BoneRole::Branch,
                BoneRole::Branch,
                BoneRole::Branch,
                BoneRole::Fixed,
                BoneRole::Fixed
            ]
        );
    }

    #[test]
    fn the_stem_softens_toward_its_top_by_the_spread() {
        let t = palm();
        assert_eq!(t.stem_stiffness_at(0, 4), 3.0);
        assert_eq!(t.stem_stiffness_at(3, 4), 1.5);
    }

    #[test]
    fn the_stem_bends_with_the_wind_more_at_each_bone_up() {
        let t = palm();
        let roles = t.bone_roles();
        let toward = Vec2::new(1.0, 0.0);
        let bend = t.wind_bend(&roles, toward, 2.0, 1.0, |_| 0.0);
        let rest = t.model_pose(&[]);
        let bent = t.model_pose(&bend);
        // Stem02, break1, Stem_end: each is pushed further along the wind than the one below.
        let push: Vec<f32> = [3, 4, 5].iter().map(|&b| bent[b].translation.x - rest[b].translation.x).collect();
        assert!(push[0] > 0.0 && push[1] > push[0] && push[2] > push[1], "{push:?}");
        // The base bone's angle: 0.012 × strength 2 × WindStem 2 ÷ StemStiffness 3.
        let (_, angle) = bend[2].to_axis_angle();
        assert!((angle - 0.016).abs() < 1e-5, "{angle}");
        // The top bone, half as stiff, bends twice as far.
        let (_, top) = bend[5].to_axis_angle();
        assert!((top - 0.032).abs() < 1e-5, "{top}");
        // No wind, no bend.
        assert!(t.wind_bend(&roles, toward, 0.0, 1.0, |_| 1.0).iter().all(|q| q.angle_between(Quat::IDENTITY) < 1e-6));
    }

    #[test]
    fn fronds_swing_by_wind_branch_over_branch_stiffness() {
        let t = palm();
        let roles = t.bone_roles();
        // Fully gusting and at the top of their swing, fronds lean 0.012 × 2 × 5 ÷ 2 = 0.06 rad
        // along the wind (plus a third of that across it).
        let bend = t.wind_bend(&roles, Vec2::new(0.0, 1.0), 2.0, 1.0, |_| 1.0);
        let lean = bend[6] * Vec3::Y;
        assert!((lean.z.atan2(lean.y) - 0.06).abs() < 0.01, "{lean}");
    }

    #[test]
    fn a_tree_falls_away_from_what_hit_it_within_its_range() {
        let mut t = palm();
        // Full circle: straight away.
        let d = t.fall_direction(Some(Vec2::new(0.6, -0.8)));
        assert!((d - Vec3::new(0.6, 0.0, -0.8)).length() < 1e-5, "{d}");
        // Game headings 90..180 only; away is heading 0 (game +Z, Bevy -Z): 90 is closer than 180.
        t.fall_direction = (90.0, 180.0);
        let d = t.fall_direction(Some(Vec2::new(0.0, -1.0)));
        assert!((d - space::heading(90.0)).length() < 1e-5, "{d}");
        // Heading 300 is nearer 180 (120 degrees) than 90 (150).
        let d = t.fall_direction(Some(space::heading(300.0).xz()));
        assert!((d - space::heading(180.0)).length() < 1e-5, "{d}");
        // Inside the range it stays put; with nothing to fall from, the middle.
        let d = t.fall_direction(Some(space::heading(120.0).xz()));
        assert!((d - space::heading(120.0)).length() < 1e-5, "{d}");
        assert!((t.fall_direction(None) - space::heading(135.0)).length() < 1e-5);
    }

    #[test]
    fn any_collision_breaks_a_palm_unless_it_uses_its_threshold() {
        let mut t = palm();
        assert_eq!(t.breaking_speed(), 0.0);
        // Threshold 50 at multiplier 1: 50 m/s; at multiplier 5: 10 m/s.
        t.use_impact_threshold = true;
        assert_eq!(t.breaking_speed(), 50.0);
        t.collision_impact_multiplier = 5.0;
        assert_eq!(t.breaking_speed(), 10.0);
    }

    #[test]
    fn fallen_parts_last_their_time_to_live_within_bounds() {
        let mut t = palm();
        t.parts_time_to_live_ms = 500.0;
        assert_eq!(t.parts_time_to_live(), 2.0);
        t.parts_time_to_live_ms = 600_000.0;
        assert_eq!(t.parts_time_to_live(), 30.0);
    }

    #[test]
    fn a_falling_tree_speeds_up_and_reaches_the_ground_in_a_couple_of_seconds() {
        // A 5 m rod tipped 3 degrees: physics puts it down in about 2 s.
        let (mut theta, mut omega, mut t) = (0.05f32, 0.0f32, 0.0f32);
        while theta < std::f32::consts::FRAC_PI_2 && t < 10.0 {
            (theta, omega) = fall_step(theta, omega, 5.0, 1.0 / 60.0);
            t += 1.0 / 60.0;
        }
        assert!((1.5..3.0).contains(&t), "{t}");
    }
}

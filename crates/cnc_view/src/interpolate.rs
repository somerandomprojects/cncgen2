//! Smooth motion between simulation ticks. The simulation moves its entities' [`Pose`]s (fixed
//! point) `TICK_HZ` times a second and never reads a `Transform`; at the end of each tick the view
//! turns every pose into a `Transform` (keeping the scale the entity was spawned with), and every
//! frame shows each entity blended between where the last two ticks left it, by how far the frame
//! is into the next tick.

use bevy::app::RunFixedMainLoopSystems;
use bevy::prelude::*;

use super::animation::Dying;
use super::pose::Pose;
use super::units::Teleported;

/// Where a simulation entity stood at the end of the last two ticks.
#[derive(Component, Clone, Copy, Debug)]
pub struct TickPose {
    pub prev: Transform,
    pub curr: Transform,
}

impl TickPose {
    /// The pose a fraction `alpha` of the way from the previous tick to the last.
    pub fn at(&self, alpha: f32) -> Transform {
        Transform {
            translation: self.prev.translation.lerp(self.curr.translation, alpha),
            rotation: self.prev.rotation.slerp(self.curr.rotation, alpha),
            scale: self.prev.scale.lerp(self.curr.scale, alpha),
        }
    }
}

/// Show the last tick as it is instead of blending toward it: headless runs, which simulate one
/// tick per update and capture what a script asked for at that tick.
#[derive(Resource, Default)]
pub struct ShowLatest(pub bool);

/// How far the frame is between the last tick and the next, 0..1.
pub fn alpha(fixed: &Time<Fixed>, latest: &ShowLatest) -> f32 {
    if latest.0 { 1.0 } else { fixed.overstep_fraction().clamp(0.0, 1.0) }
}

pub fn plugin(app: &mut App) {
    app.init_resource::<ShowLatest>()
        .add_systems(FixedLast, record)
        .add_systems(RunFixedMainLoop, blend.in_set(RunFixedMainLoopSystems::AfterFixedMainLoop));
}

/// Keeps the last two ticks' poses as transforms; a new entity, or one that jumped (a unit leaving
/// a tunnel), starts from where it is.
fn record(
    mut commands: Commands,
    tick: Res<super::SimTick>,
    mut poses: Query<(&Pose, &Transform, &mut TickPose, Option<&Teleported>), Without<Dying>>,
    mut new: Query<(Entity, &Pose, &mut Transform), Without<TickPose>>,
) {
    for (sim, tf, mut pose, teleported) in &mut poses {
        let now = sim.to_transform(tf.scale);
        let jumped = teleported.is_some_and(|t| t.0 == tick.0);
        pose.prev = if jumped { now } else { pose.curr };
        pose.curr = now;
    }
    for (e, sim, mut tf) in &mut new {
        let now = sim.to_transform(tf.scale);
        *tf = now;
        commands.entity(e).insert(TickPose { prev: now, curr: now });
    }
}

fn blend(fixed: Res<Time<Fixed>>, latest: Res<ShowLatest>, mut q: Query<(&mut Transform, &TickPose), Without<Dying>>) {
    let alpha = alpha(&fixed, &latest);
    for (mut tf, pose) in &mut q {
        tf.set_if_neq(pose.at(alpha));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_frame_between_ticks_shows_the_pose_between_them() {
        let pose = TickPose {
            prev: Transform::from_xyz(0.0, 0.0, 0.0),
            curr: Transform::from_xyz(2.0, 0.0, -4.0).with_rotation(Quat::from_rotation_y(1.0)),
        };
        assert_eq!(pose.at(0.0), pose.prev);
        assert_eq!(pose.at(1.0).translation, pose.curr.translation);
        let half = pose.at(0.5);
        assert!(half.translation.abs_diff_eq(Vec3::new(1.0, 0.0, -2.0), 1e-6));
        assert!(half.rotation.abs_diff_eq(Quat::from_rotation_y(0.5), 1e-6));
    }
}

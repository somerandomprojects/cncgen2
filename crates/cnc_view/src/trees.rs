//! Destructible trees as drawn: standing palms bend their bones in the level's wind; a tree that
//! starts to fall straightens them (its fall is `cnc_sim::trees`).

use bevy::prelude::*;

use super::ViewStep;
use crate::level::PlacedTree;
use crate::vegetation::{self, BoneRole};
pub use cnc_sim::trees::*;

pub fn plugin(app: &mut App) {
    app.add_systems(Update, (setup_sway, straighten, sway).chain().in_set(ViewStep::Presentation));
}

/// A standing tree's bones' roles and its place in the wind's gusts.
#[derive(Component)]
struct Sway {
    roles: Vec<BoneRole>,
    phase: f32,
}

fn setup_sway(mut commands: Commands, trees: Query<(Entity, &PlacedTree, &Transform), Added<PlacedTree>>) {
    for (e, placed, tf) in &trees {
        commands.entity(e).insert(Sway { roles: placed.tree.bone_roles(), phase: tf.translation.xz().dot(Vec2::new(0.05, 0.08)) });
    }
}

/// A tree that starts to fall stops swaying, its bones back in their rest pose.
fn straighten(mut commands: Commands, trees: Query<(Entity, &PlacedTree), Added<Falling>>, mut bones: Query<&mut Transform, Without<PlacedTree>>) {
    for (e, placed) in &trees {
        for (b, &joint) in placed.joints.iter().enumerate() {
            if let Ok(mut bone) = bones.get_mut(joint) {
                *bone = placed.tree.base_pose[b];
            }
        }
        commands.entity(e).remove::<Sway>();
    }
}

/// Standing trees bend their bones in the wind.
fn sway(
    view: Res<super::ViewData>,
    time: Res<Time>,
    trees: Query<(&PlacedTree, &Sway, &Transform)>,
    mut bones: Query<&mut Transform, Without<PlacedTree>>,
) {
    let wind = &view.lighting.wind;
    let t = time.elapsed_secs();
    for (placed, tree, tf) in &trees {
        let tree_data = &placed.tree;
        let toward = (tf.rotation.inverse() * Vec3::new(wind.direction.x, 0.0, wind.direction.y)).xz();
        let gust = vegetation::gust(t, wind.rate, tree.phase);
        let bend = tree_data.wind_bend(&tree.roles, toward, wind.strength, gust, |b| vegetation::swing(t, wind.rate, tree.phase, b));
        for ((&joint, base), bend) in placed.joints.iter().zip(&tree_data.base_pose).zip(bend) {
            if let Ok(mut bone) = bones.get_mut(joint) {
                bone.rotation = bend * base.rotation;
            }
        }
    }
}

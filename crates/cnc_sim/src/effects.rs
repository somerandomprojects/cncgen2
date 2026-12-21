//! The game's particle effects as the rules use them: requests to play one (the view decodes and
//! draws them), and the index of the data's asset names that weapon and effect blueprints refer to.

use bevy::prelude::*;

use super::GameData;
use super::units::PlayerId;
use crate::blueprint::NameIndex;
use crate::num::{Num, Vec3n};
use crate::pose::{Basis, Pose};

pub fn plugin(app: &mut App) {
    app.add_message::<SpawnEffect>().add_message::<Shatter>().add_systems(Startup, build_index);
}

/// Asset names by EBX file GUID (vfx, emitters, projectiles and other blueprints under `_rts/`):
/// how weapon, projectile and effect blueprints find what they refer to.
#[derive(Resource)]
pub struct AssetNames(pub Option<NameIndex>);

pub fn build_index(mut commands: Commands, data: Res<GameData>) {
    let started = std::time::Instant::now();
    let names = NameIndex::build(&data.archive, &["_rts/", "systems/emitter/"]).map_err(|e| warn!("effect name index: {e:#}")).ok();
    debug!("effect name index built in {:.0?}", started.elapsed());
    commands.insert_resource(AssetNames(names));
}

/// Play the effect blueprint `name` where `pose` stands, turned as it is (its forward is where
/// muzzle flashes and sprays point).
#[derive(Message, Clone)]
pub struct SpawnEffect {
    pub name: String,
    pub pose: Pose,
    pub scale: Num,
    /// Entity the effect rides on (trails); it stops when that entity is gone.
    pub follow: Option<Entity>,
    /// PlayerId whose effect this is; fog of war hides it where the player can't see.
    pub owner: Option<PlayerId>,
}

impl SpawnEffect {
    pub fn at(name: impl Into<String>, at: Vec3n) -> Self {
        SpawnEffect { name: name.into(), pose: Pose::at(at), scale: Num::ONE, follow: None, owner: None }
    }

    pub fn owned_by(self, team: PlayerId) -> Self {
        SpawnEffect { owner: Some(team), ..self }
    }

    pub fn scaled(self, scale: Num) -> Self {
        SpawnEffect { scale, ..self }
    }

    /// Pointing the effect's forward along `dir`.
    pub fn toward(self, dir: Vec3n) -> Self {
        SpawnEffect { pose: facing(dir).pose_at(self.pose.pos), ..self }
    }

    pub fn following(self, entity: Entity) -> Self {
        SpawnEffect { follow: Some(entity), ..self }
    }
}

/// Fling the pieces of a debris-cluster model (`{cluster}_mesh`) placed at `pose`, at `scale`.
#[derive(Message)]
pub struct Shatter {
    pub cluster: String,
    pub pose: Pose,
    pub scale: Vec3n,
}

/// The turn taking the emitter's forward (Frostbite +Z, Bevy -Z) onto `dir`.
pub fn facing(dir: Vec3n) -> Basis {
    let dir = dir.normalize_or(-Vec3n::Z);
    let up = if dir.y.abs() > Num::ratio(99, 100) { Vec3n::Z } else { Vec3n::Y };
    Basis::looking_to(dir, up)
}

//! What a level places: static meshes (props and trees among them), gameplay landmarks and the
//! player roles; the simulation's part of a level, read along with the rest by `level`.

use bevy::math::{Quat, Vec3};
use bevy::transform::components::Transform;

use crate::vegetation::VegetationTree;

/// One static mesh instance.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct Placement {
    /// MeshSet resource name, e.g. `_rts/art/civilian/.../foo_mesh`.
    pub mesh: String,
    /// Bevy-space world transform.
    pub transform: Transform,
    /// Blueprint the mesh came from; static model group members have none.
    pub blueprint: Option<String>,
    /// Created by the game's simulation rather than the client: see [`simulation_entity`]. A
    /// client whose simulation isn't running (the capture harness's loopback server) never draws
    /// these.
    pub simulated: bool,
    /// A destructible tree (`VegetationTreeEntityData`): its mesh is skinned to the tree's bones.
    pub tree: Option<VegetationTree>,
}

/// A designer-placed gameplay object such as a resource centre or oil well.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct Landmark {
    pub blueprint: String,
    /// Bevy-space position.
    pub position: Vec3,
    /// Bevy-space orientation; resource nodes lay out their harvest points with it.
    pub rotation: Quat,
    /// Start point (0-based) of the player the level gives this object to (`OwnedBy`), e.g. a
    /// bunker at each base; neutral objects have none.
    pub owner: Option<usize>,
}

/// One of the level description's player roles (`RtsPlayerRole`): who the level expects at a
/// start point. The data assigns no teams.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct PlayerRole {
    pub name: String,
    /// e.g. `Skirmish_AI`.
    pub role: String,
    /// Start point (0-based).
    pub start: usize,
}

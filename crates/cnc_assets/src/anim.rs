//! Skeletons, skinning data and animation for C&C (2013) units.
//!
//! Frostbite stores skinned vertices in model space (bind pose), so a joint's inverse bind matrix is
//! the inverse of its skeleton `ModelPose`. All transforms are converted into Bevy space like the
//! meshes in `fbassets` (see [`crate::space`]).

use anyhow::{Context, Result, ensure};
#[cfg(feature = "render")]
use bevy::asset::Assets;
use bevy::ecs::component::Component;
#[cfg(feature = "render")]
use bevy::ecs::system::Commands;
use bevy::math::{Mat4, Vec3};
#[cfg(feature = "render")]
use bevy::mesh::skinning::{SkinnedMesh, SkinnedMeshInverseBindposes};
#[cfg(feature = "render")]
use bevy::mesh::{Mesh, VertexAttributeValues};
#[cfg(feature = "render")]
use bevy::prelude::{Entity, Name, Visibility};
use bevy::transform::components::Transform;

use crate::ebx::{Ebx, Value};
use crate::fb::Archive;
use crate::fbassets::{self, RawMeshSet, USAGE_BLEND_INDICES, USAGE_BLEND_WEIGHTS};
use crate::space;

mod clips;
mod codec;
pub mod gd;

pub use clips::{ActorClip, AntLibrary, ClipData, ClipRole, ClipTag, MASTER_PACKAGE, Track, clips_for, signal_at};
pub use codec::{Keys, RawAnimation, VbrAnimation, decode_raw, decode_vbr};

const FORMAT_UBYTE4: u8 = 0x0C;
const FORMAT_UBYTE4N: u8 = 0x0D;

#[derive(Clone)]
pub struct Skeleton {
    pub names: Vec<String>,
    /// Parent bone index; `None` for roots.
    pub parents: Vec<Option<usize>>,
    /// Bind pose relative to the parent bone, already converted to Bevy space.
    pub local: Vec<Transform>,
    /// Bind pose in model space, already converted to Bevy space.
    pub model: Vec<Mat4>,
}

/// Frostbite `LinearTransform` uses row vectors (`p * M`): rows are right, up, forward, translation.
fn linear_transform(v: &Value) -> Result<Mat4> {
    let row = |name: &str| -> Result<Vec3> {
        let r = v.field(name).with_context(|| format!("LinearTransform.{name}"))?;
        let c = |k: &str| r.field(k).and_then(Value::as_f32).context("Vec3 component");
        Ok(Vec3::new(c("x")?, c("y")?, c("z")?))
    };
    Ok(space::linear_transform(row("right")?, row("up")?, row("forward")?, row("trans")?))
}

impl Skeleton {
    pub fn load(archive: &Archive, ebx_name: &str) -> Result<Skeleton> {
        let asset = Ebx::parse(&archive.read_ebx(ebx_name)?)?;
        let sk = asset
            .instances
            .iter()
            .map(|i| &i.value)
            .find(|v| v.field("Hierarchy").is_some())
            .with_context(|| format!("{ebx_name} has no SkeletonAsset"))?;
        let names: Vec<String> = sk.field("BoneNames").map_or(&[][..], Value::items).iter().map(|n| n.as_str().unwrap_or("").to_owned()).collect();
        let parents: Vec<Option<usize>> =
            sk.field("Hierarchy").map_or(&[][..], Value::items).iter().map(|p| p.as_i64().and_then(|p| usize::try_from(p).ok())).collect();
        let local = sk
            .field("LocalPose")
            .map_or(&[][..], Value::items)
            .iter()
            .map(|t| Ok(Transform::from_matrix(linear_transform(t)?)))
            .collect::<Result<Vec<_>>>()?;
        let model = sk.field("ModelPose").map_or(&[][..], Value::items).iter().map(linear_transform).collect::<Result<Vec<_>>>()?;
        ensure!(names.len() == parents.len() && names.len() == local.len() && names.len() == model.len(), "{ebx_name}: inconsistent skeleton arrays");
        Ok(Skeleton { names, parents, local, model })
    }

    pub fn bone(&self, name: &str) -> Option<usize> {
        self.names.iter().position(|n| n.eq_ignore_ascii_case(name))
    }

    /// Spawns one entity per bone (in bind pose) under `root` and returns them in bone order.
    #[cfg(feature = "render")]
    pub fn spawn_joints(&self, commands: &mut Commands, root: Entity) -> Vec<Entity> {
        let mut joints: Vec<Entity> = Vec::with_capacity(self.names.len());
        for (i, name) in self.names.iter().enumerate() {
            // Frostbite orders bones parent-first, so the parent entity already exists.
            let parent = self.parents[i].map_or(root, |p| joints[p]);
            let e =
                commands.spawn((Name::new(name.clone()), Bone(i), self.local[i], Visibility::default())).insert(bevy::prelude::ChildOf(parent)).id();
            joints.push(e);
        }
        joints
    }

    /// Skinning component for meshes whose joint indices are skeleton bone indices
    /// (as produced by [`SectionSkin::apply`]).
    #[cfg(feature = "render")]
    pub fn skinned_mesh(&self, joints: Vec<Entity>, bindposes: &mut Assets<SkinnedMeshInverseBindposes>) -> SkinnedMesh {
        let inverse = self.model.iter().map(Mat4::inverse).collect::<Vec<_>>();
        SkinnedMesh { inverse_bindposes: bindposes.add(SkinnedMeshInverseBindposes::from(inverse)), joints }
    }
}

/// Index of a bone in its [`Skeleton`], attached to each joint entity.
#[derive(Component, Clone, Copy)]
pub struct Bone(pub usize);

/// Per-vertex skinning data for one MeshSet section, with indices remapped to skeleton bones.
pub struct SectionSkin {
    pub joints: Vec<[u16; 4]>,
    pub weights: Vec<[f32; 4]>,
}

#[cfg(feature = "render")]
impl SectionSkin {
    pub fn apply(&self, mesh: &mut Mesh) {
        mesh.insert_attribute(Mesh::ATTRIBUTE_JOINT_INDEX, VertexAttributeValues::Uint16x4(self.joints.clone()));
        mesh.insert_attribute(Mesh::ATTRIBUTE_JOINT_WEIGHT, self.weights.clone());
    }
}

/// Skin data for every LOD0 section, indexed like `fbassets::Section::source_index`;
/// `None` for sections without blend data.
pub fn load_section_skins(archive: &Archive, mesh_name: &str) -> Result<Vec<Option<SectionSkin>>> {
    let RawMeshSet { header, geometry: geo } = fbassets::read_mesh_set(archive, mesh_name)?;
    let skins = header.lod0.sections.iter().map(|s| {
        let indices = s.element(USAGE_BLEND_INDICES).filter(|e| e.format == FORMAT_UBYTE4)?;
        let weights = s.element(USAGE_BLEND_WEIGHTS).filter(|e| e.format == FORMAT_UBYTE4N)?;
        let (vertex_count, stride) = (s.vertex_count as usize, s.vertex_stride as usize);
        let mut joints = Vec::with_capacity(vertex_count);
        let mut blend = Vec::with_capacity(vertex_count);
        for v in 0..vertex_count {
            let at = s.vertex_offset as usize + v * stride;
            let idx = &geo[at + indices.offset as usize..][..4];
            let w = &geo[at + weights.offset as usize..][..4];
            let mut j = [0u16; 4];
            let mut wf = [0f32; 4];
            for k in 0..4 {
                wf[k] = w[k] as f32 / 255.0;
                // Blend indices address the section's bone list; unweighted slots point at bone 0.
                j[k] = if wf[k] == 0.0 { 0 } else { s.bones.get(idx[k] as usize).copied().unwrap_or(0) };
            }
            let sum: f32 = wf.iter().sum();
            if sum > 0.0 {
                wf.iter_mut().for_each(|x| *x /= sum);
            } else {
                wf[0] = 1.0;
            }
            joints.push(j);
            blend.push(wf);
        }
        Some(SectionSkin { joints, weights: blend })
    });
    Ok(skins.collect())
}

/// Finds the skeleton EBX for a unit: `<unit>_skl` by convention, otherwise the only (or first)
/// `*_skl` asset in the unit's folder (e.g. `masterelitesoldier_skl`).
pub fn find_skeleton(archive: &Archive, unit_path: &str) -> Option<String> {
    let exact = format!("{unit_path}_skl");
    if archive.ebx.contains_key(&exact) {
        return Some(exact);
    }
    let dir = format!("{}/", unit_path.rsplit_once('/')?.0);
    archive.ebx.keys().filter(|n| n.starts_with(&dir) && n.ends_with("_skl") && !n[dir.len()..].contains('/')).min().cloned()
}

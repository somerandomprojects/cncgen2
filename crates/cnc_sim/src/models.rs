//! What the rules know of a unit's model: which mesh and rig it is, its bounds, its skeleton's
//! bind pose and its door. The simulation gives an entity a [`Look`]; the view draws it.

use bevy::prelude::*;

use super::players::PlayerId;
use crate::anim::{self, Skeleton};
use crate::blueprint::UnitDef;
use crate::fb::Archive;
use crate::fbassets::{self, MaterialDb};
use crate::lookup::LookupMap;
use crate::num::{Num, Vec3n};

/// A model as the rules see it: data only, no meshes or materials.
#[derive(Clone)]
pub struct ModelInfo {
    /// Path the model is known by (its art path, or a variant's).
    pub key: String,
    /// Art path of the rig the mesh belongs to; animation clips are named after it.
    pub art_path: String,
    /// The MeshSet resource drawn.
    pub mesh: String,
    pub skeleton: Option<Skeleton>,
    /// Bounds in model space, converted from the mesh's at load.
    pub min: Vec3n,
    pub max: Vec3n,
}

impl ModelInfo {
    /// A model by art path: the best-textured of its skinned mesh, its folder rig's skinned mesh
    /// and its plain mesh; its skeleton from its folder, else the blueprint's `master` skeleton.
    pub fn load(archive: &Archive, db: &MaterialDb, path: &str, master: Option<&str>) -> anyhow::Result<ModelInfo> {
        // The skinned variant is the animated, fully textured mesh where it exists. Squad members
        // (`eu_riflesoldier01`) only have a placeholder mesh of their own; their rig is named after
        // the folder (`eu_riflesoldier`). Among the candidates, take the best-textured one.
        let dir = path.rsplit_once('/').map_or("", |(d, _)| d);
        let folder_rig = format!("{dir}/{}", dir.rsplit('/').next().unwrap_or(dir));
        let textured = |mesh: &str| db.mesh_textures(archive, mesh).unwrap_or_default().iter().filter(|t| t.diffuse.is_some()).count();
        let (rig_path, mesh, _) = [(path, "_skn_mesh"), (folder_rig.as_str(), "_skn_mesh"), (path, "_mesh")]
            .into_iter()
            .map(|(rig, suffix)| (rig.to_owned(), format!("{rig}{suffix}")))
            .filter(|(_, m)| archive.res.contains_key(m))
            .map(|(rig, m)| {
                let n = textured(&m);
                (rig, m, n)
            })
            .reduce(|best, other| if other.2 > best.2 { other } else { best })
            .ok_or_else(|| anyhow::anyhow!("no mesh for {path}"))?;
        // GLA and APA infantry share another faction's rig: the blueprint names its master skeleton,
        // whose folder holds the skeleton itself.
        let master = master.and_then(|m| anim::find_skeleton(archive, m.trim_end_matches("_mskl")));
        let skeleton = anim::find_skeleton(archive, &rig_path)
            .or(master)
            .and_then(|name| Skeleton::load(archive, &name).map_err(|e| warn!("skeleton {name}: {e:#}")).ok());
        let (min, max) = fbassets::mesh_bounds(archive, &mesh)?;
        Ok(ModelInfo { key: path.to_owned(), art_path: rig_path, mesh, skeleton, min: Vec3n::from_vec3(min), max: Vec3n::from_vec3(max) })
    }

    /// A damage-state or debris variant of a model, exactly `{path}_mesh`, on the base model's rig.
    pub fn load_variant(archive: &Archive, base: Option<&ModelInfo>, path: &str) -> anyhow::Result<ModelInfo> {
        let mesh = format!("{path}_mesh");
        anyhow::ensure!(archive.res.contains_key(&mesh), "no mesh {mesh}");
        let (min, max) = fbassets::mesh_bounds(archive, &mesh)?;
        let (min, max) = (Vec3n::from_vec3(min), Vec3n::from_vec3(max));
        Ok(ModelInfo {
            key: path.to_owned(),
            art_path: base.map_or_else(|| path.to_owned(), |b| b.art_path.clone()),
            mesh,
            skeleton: base.and_then(|b| b.skeleton.clone()),
            min,
            max,
        })
    }

    pub fn skeleton(&self) -> Option<&Skeleton> {
        self.skeleton.as_ref()
    }

    /// A production structure's door (`DoorBottom_JNT`, `RollingDoor01_JNT`) in model space: its
    /// position on the ground and its outward direction, the door joint's forward (-Z) axis.
    /// Doors aren't always on the structure's front; the command center's sits on a diagonal face.
    pub fn door(&self) -> Option<(Vec3n, Vec3n)> {
        let skeleton = self.skeleton()?;
        let names = || skeleton.names.iter().enumerate().map(|(i, n)| (i, n.to_ascii_lowercase()));
        let (i, _) = names()
            .find(|(_, n)| n.contains("door") && (n.contains("bottom") || n.contains("01")))
            .or_else(|| names().find(|(_, n)| n.contains("door")))?;
        let joint = skeleton.model[i];
        let outward = (-Vec3n::from_vec3(joint.z_axis.truncate())).with_y(Num::ZERO).try_normalize()?;
        Some((Vec3n::from_vec3(joint.w_axis.truncate()).with_y(Num::ZERO), outward))
    }

    pub fn footprint_radius(&self) -> Num {
        let extent = self.max - self.min;
        extent.x.max(extent.z) * Num::HALF
    }
}

/// Models by key, loaded on first use.
#[derive(Resource, Default)]
pub struct Models {
    infos: LookupMap<String, Option<ModelInfo>>,
}

impl Models {
    pub fn get(&mut self, archive: &Archive, db: &MaterialDb, art_path: &str, master: Option<&str>) -> Option<&ModelInfo> {
        if !self.infos.contains_key(art_path) {
            let info = ModelInfo::load(archive, db, art_path, master).map_err(|e| warn!("model {art_path}: {e:#}")).ok();
            self.infos.insert(art_path.to_owned(), info);
        }
        self.peek(art_path)
    }

    /// A unit's model, using its blueprint's master skeleton when its folder has none.
    pub fn get_unit(&mut self, archive: &Archive, db: &MaterialDb, def: &UnitDef) -> Option<&ModelInfo> {
        self.get(archive, db, def.art_path.as_deref()?, def.master_skeleton.as_deref())
    }

    /// A variant of an already-loaded model (see [`ModelInfo::load_variant`]).
    pub fn get_variant(&mut self, archive: &Archive, base: &str, path: &str) -> Option<&ModelInfo> {
        if !self.infos.contains_key(path) {
            let info = ModelInfo::load_variant(archive, self.peek(base), path).ok();
            self.infos.insert(path.to_owned(), info);
        }
        self.peek(path)
    }

    /// Makes `info` the model of its key, without loading anything: models that aren't in the
    /// data (tests, tools).
    pub fn insert(&mut self, info: ModelInfo) {
        self.infos.insert(info.key.clone(), Some(info));
    }

    /// An already-loaded model.
    pub fn peek(&self, key: &str) -> Option<&ModelInfo> {
        self.infos.get(key).and_then(Option::as_ref)
    }
}

/// The model the view draws an entity with, in its owner's colours (its key in [`Models`]).
#[derive(Component, Clone, Debug, PartialEq)]
pub struct Look {
    pub key: String,
    pub team: PlayerId,
}

/// Upgrade add-ons on a unit, each with its offset; the view draws them rising into place.
#[derive(Component, Clone, Debug, Default, PartialEq)]
pub struct AddOns(pub Vec<(String, Vec3n)>);

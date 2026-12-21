//! What weapons look like, from the blueprints: muzzle effects (`RtsWeaponData.FireEffects`), the
//! projectile each shot launches (mesh, trail effect, gravity) and the effect it detonates with.
//!
//! A weapon component's `WeaponNames` and `Weapons` are parallel lists, so visuals are keyed by the
//! same weapon names the attack-range specs (and [`crate::blueprint::WeaponDef`]) use.

use std::collections::HashMap;

use anyhow::Result;
use bevy::math::{Mat4, Quat, Vec3};
use serde::de::DeserializeOwned;

use crate::blueprint::NameIndex;
use crate::ebx::{self, Ebx, Ref, Value};
use crate::fb::Archive;
use crate::space;

/// Classes a shot's `ProjectileData` can be; all share the projectile base fields read here.
const PROJECTILE_CLASSES: &[&str] = &["RtsMissileEntityData", "RtsMeshProjectileEntityData", "RtsProjectileEntityData", "RtsBulletEntityData"];

/// A weapon is fired by every weapon component carrying its name (twin pods, a launcher's tubes),
/// each with its own mount and `RtsWeaponData`; a volley fires all of them.
#[derive(Debug, Clone, Default)]
pub struct WeaponVisual {
    pub barrels: Vec<Barrel>,
}

impl WeaponVisual {
    /// The first barrel's first projectile, which stands for the weapon.
    pub fn projectile(&self) -> Option<&ProjectileVisual> {
        self.barrels.first()?.shots.first()?.projectile.as_ref()
    }

    pub fn fire_effects(&self) -> impl Iterator<Item = &FireEffect> {
        self.barrels.iter().flat_map(|b| &b.fire)
    }

    pub fn shots(&self) -> impl Iterator<Item = &ShotVisual> {
        self.barrels.iter().flat_map(|b| &b.shots)
    }
}

/// One weapon component.
#[derive(Debug, Clone)]
pub struct Barrel {
    pub mount: Mount,
    /// Off until something switches it on (the barrels an upgrade's parts add).
    pub enabled: bool,
    /// Effects played at the muzzle, offset (Bevy space, in the aim frame) from the mount.
    pub fire: Vec<FireEffect>,
    /// Fire effects play for every projectile rather than once per volley.
    pub per_projectile: bool,
    pub shots: Vec<ShotVisual>,
}

/// Where a weapon component sits on its unit.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Mount {
    /// Placement in the unit's frame (Bevy space), through the components it sits under.
    pub position: Vec3,
    pub rotation: Quat,
    /// Name hash of the skeleton bone a property connection drives the component's transform with.
    pub bone: Option<u32>,
}

#[derive(Debug, Clone)]
pub struct FireEffect {
    pub effect: String,
    pub offset: Vec3,
    pub rotation: Quat,
}

#[derive(Debug, Clone, Default)]
pub struct ShotVisual {
    /// Launch point relative to the weapon mount, Bevy space, in the aim frame.
    pub offset: Vec3,
    pub speed: f32,
    /// Seconds after the volley starts that the first projectile leaves.
    pub delay: f32,
    /// Extra shots fired in the same volley.
    pub repeat: u32,
    /// Seconds between repeats, drawn from this range.
    pub interval: (f32, f32),
    /// Percent of projectiles that hit; the rest land within the miss radius.
    pub hit_rate: u32,
    /// Miss radius near and far, and the distances they apply at.
    pub miss: [f32; 4],
    pub projectile: Option<ProjectileVisual>,
}

impl ShotVisual {
    /// How far off a miss lands when shooting from `distance` away.
    pub fn miss_radius(&self, distance: f32) -> f32 {
        let [near, near_at, far, far_at] = self.miss;
        if far_at <= near_at {
            return near;
        }
        near + (far - near) * ((distance - near_at) / (far_at - near_at)).clamp(0.0, 1.0)
    }
}

#[derive(Debug, Clone, Default)]
pub struct ProjectileVisual {
    /// Art path of the projectile's mesh (without the `_mesh` suffix).
    pub mesh: Option<String>,
    pub trail: Option<String>,
    /// Percent of projectiles that show the trail.
    pub trail_chance: u32,
    /// Vertical acceleration, m/s² (negative pulls down). Straight-flying missiles ignore it.
    pub gravity: f32,
    /// Flies a straight line (`StraightTrajectoryState`) rather than a ballistic or launch arc.
    pub straight: bool,
    pub time_to_live: f32,
    pub detonation: Option<String>,
    pub blast_radius: f32,
    /// Physics material, which picks the impact effect against what it hits when it has no
    /// detonation effect (see [`crate::materials`]).
    pub material: Option<crate::materials::Material>,
}

mod raw {
    use serde::Deserialize;

    use crate::ebx::Ref;

    #[derive(Deserialize, Default, Clone, Copy)]
    #[serde(default)]
    pub struct V3 {
        pub x: f32,
        pub y: f32,
        pub z: f32,
    }

    #[derive(Deserialize)]
    #[serde(default, rename_all = "PascalCase")]
    pub struct WeaponComponent {
        pub weapon_names: Vec<String>,
        pub weapons: Vec<Ref>,
        pub enabled: bool,
    }

    impl Default for WeaponComponent {
        fn default() -> Self {
            WeaponComponent { weapon_names: Vec::new(), weapons: Vec::new(), enabled: true }
        }
    }

    #[derive(Deserialize, Default)]
    #[serde(default, rename_all = "PascalCase")]
    pub struct WeaponData {
        pub play_fire_effects_per_projectile: bool,
        pub fire_effects: Vec<FireEffect>,
        pub shots: Vec<Ref>,
    }

    #[derive(Deserialize, Default)]
    #[serde(default, rename_all = "PascalCase")]
    pub struct FireEffect {
        pub effect: Ref,
        pub offset: V3,
        pub rotation: V3,
    }

    #[derive(Deserialize, Default)]
    #[serde(default, rename_all = "PascalCase")]
    pub struct ShotConfig {
        pub initial_position: V3,
        pub initial_speed: f32,
        pub spawn_delay: f32,
        pub repeat_fire: i64,
        pub minimum_delay: f32,
        pub maximum_delay: f32,
        pub hit_rate: i64,
        pub miss_radius: f32,
        pub miss_radius_near_distance: f32,
        pub miss_radius_far: f32,
        pub miss_radius_far_distance: f32,
        pub projectile_data: Ref,
    }

    #[derive(Deserialize, Default)]
    #[serde(default, rename_all = "PascalCase")]
    pub struct Projectile {
        pub gravity: f32,
        pub time_to_live: f32,
        pub explosion: Ref,
        pub mesh: Ref,
        pub trail_effect: Ref,
        pub trail_effect_chance: i64,
        pub starting_state: String,
        pub material_pair: Ref,
    }

    #[derive(Deserialize, Default)]
    #[serde(default, rename_all = "PascalCase")]
    pub struct Explosion {
        pub detonation_effect: Ref,
        pub blast_radius: f32,
        pub shockwave_radius: f32,
    }
}

impl raw::V3 {
    fn bevy(self) -> Vec3 {
        space::vec3(Vec3::new(self.x, self.y, self.z))
    }
}

/// The field a property connection drives a component's placement with.
const TRANSFORM_FIELD: u32 = name_hash("Transform");

/// Frostbite's field and bone name hash.
pub const fn name_hash(name: &str) -> u32 {
    let b = name.as_bytes();
    let mut h: u32 = 5381;
    let mut i = 0;
    while i < b.len() {
        h = h.wrapping_mul(33) ^ b[i] as u32;
        i += 1;
    }
    h
}

/// The placement of each component instance (by 0-based index) in its unit's frame: its own
/// transform under its parents' (the entity itself is the unit frame), and the bone driving it.
fn mounts(doc: &Ebx) -> impl Fn(usize) -> Mount + '_ {
    let index = |v: Option<&Value>| match v {
        Some(Value::Instance(i)) => i.checked_sub(1),
        _ => None,
    };
    let mut parent: HashMap<usize, usize> = HashMap::new();
    for (i, inst) in doc.instances.iter().enumerate() {
        for c in inst.value.field("Components").map_or(&[][..], Value::items) {
            if let Some(child) = index(Some(c)) {
                parent.entry(child).or_insert(i);
            }
        }
    }
    let mut bones: HashMap<usize, u32> = HashMap::new();
    for c in doc.instances.iter().flat_map(|i| i.value.field("PropertyConnections").map_or(&[][..], Value::items)) {
        let (Some(target), Some(source_id), Some(target_id)) =
            (index(c.field("Target")), c.field("SourceFieldId").and_then(Value::as_i64), c.field("TargetFieldId").and_then(Value::as_i64))
        else {
            continue;
        };
        if target_id as i32 as u32 == TRANSFORM_FIELD {
            bones.entry(target).or_insert(source_id as i32 as u32);
        }
    }
    move |mut i| {
        let local = |i: usize| doc.instances[i].value.field("Transform").and_then(space::ebx_transform).unwrap_or(Mat4::IDENTITY);
        let bone = bones.get(&i).copied();
        let mut m = local(i);
        let mut depth = 0;
        while let Some(&p) = parent.get(&i) {
            if !parent.contains_key(&p) || depth > 8 {
                break;
            }
            m = local(p) * m;
            i = p;
            depth += 1;
        }
        let (_, rotation, position) = m.to_scale_rotation_translation();
        Mount { position, rotation, bone }
    }
}

/// Follows references within a blueprint and into the files it imports.
pub struct Resolver<'a> {
    archive: &'a Archive,
    index: &'a NameIndex,
    files: HashMap<String, Option<Ebx>>,
}

impl<'a> Resolver<'a> {
    pub fn new(archive: &'a Archive, index: &'a NameIndex) -> Self {
        Resolver { archive, index, files: HashMap::new() }
    }

    /// Asset name a reference's file goes by (imports only).
    pub fn name(&self, r: &Ref) -> Option<String> {
        r.file().and_then(|f| self.index.get(f)).map(str::to_owned)
    }

    fn file(&mut self, name: &str) -> Option<&Ebx> {
        if !self.files.contains_key(name) {
            let ebx = self.archive.read_ebx(name).and_then(|d| Ebx::parse(&d)).ok();
            self.files.insert(name.to_owned(), ebx);
        }
        self.files[name].as_ref()
    }

    /// Deserializes what `r` points at: an instance of `doc` (the file named `owner`) or of an imported file.
    fn read<T: DeserializeOwned>(&mut self, owner: &str, r: &Ref) -> Option<(String, T)> {
        match r {
            Ref::Null => None,
            Ref::Instance(_) => {
                let doc = self.file(owner)?;
                Some((owner.to_owned(), doc.read_ref::<T>(r)?.ok()?))
            }
            Ref::Import { instance, .. } => {
                let name = self.name(r)?;
                let doc = self.file(&name)?;
                let inst = doc.instances.iter().find(|i| i.guid == *instance)?;
                let value = ebx::from_instance(doc, inst).ok()?;
                Some((name, value))
            }
        }
    }

    /// Visuals of every named weapon on a unit blueprint.
    pub fn unit(&mut self, blueprint: &str) -> Result<HashMap<String, WeaponVisual>> {
        let components: Vec<(Mount, raw::WeaponComponent)> = {
            let doc = self.file(blueprint).ok_or_else(|| anyhow::anyhow!("{blueprint} not found"))?;
            let mounts = mounts(doc);
            doc.instances
                .iter()
                .enumerate()
                .filter(|(_, i)| i.type_name == "RtsWeaponComponentData")
                .map(|(n, i)| Ok((mounts(n), ebx::from_instance(doc, i)?)))
                .collect::<Result<_, ebx::DeError>>()?
        };
        let mut weapons: HashMap<String, WeaponVisual> = HashMap::new();
        for (mount, component) in components {
            for (name, data) in component.weapon_names.iter().zip(&component.weapons) {
                let Some((owner, data)) = self.read::<raw::WeaponData>(blueprint, data) else { continue };
                let mut barrel = self.barrel(&owner, mount, data);
                barrel.enabled = component.enabled;
                weapons.entry(name.clone()).or_default().barrels.push(barrel);
            }
        }
        Ok(weapons)
    }

    fn barrel(&mut self, owner: &str, mount: Mount, data: raw::WeaponData) -> Barrel {
        let fire = data
            .fire_effects
            .iter()
            .filter_map(|f| {
                Some(FireEffect {
                    effect: self.name(&f.effect)?,
                    offset: f.offset.bevy(),
                    rotation: space::euler_yxz(f.rotation.y, -f.rotation.x, f.rotation.z),
                })
            })
            .collect();
        let shots = data
            .shots
            .iter()
            .filter_map(|s| {
                let (owner, shot) = self.read::<raw::ShotConfig>(owner, s)?;
                Some(ShotVisual {
                    offset: shot.initial_position.bevy(),
                    speed: shot.initial_speed,
                    delay: shot.spawn_delay.max(0.0),
                    repeat: shot.repeat_fire.clamp(0, 16) as u32,
                    interval: (shot.minimum_delay.max(0.0), shot.maximum_delay.max(shot.minimum_delay).max(0.0)),
                    hit_rate: shot.hit_rate.clamp(0, 100) as u32,
                    miss: [shot.miss_radius, shot.miss_radius_near_distance, shot.miss_radius_far, shot.miss_radius_far_distance],
                    projectile: self.read::<raw::Projectile>(&owner, &shot.projectile_data).map(|(o, p)| self.projectile(&o, p)),
                })
            })
            .collect();
        Barrel { mount, enabled: true, fire, per_projectile: data.play_fire_effects_per_projectile, shots }
    }

    fn projectile(&mut self, owner: &str, p: raw::Projectile) -> ProjectileVisual {
        let explosion = self.read::<raw::Explosion>(owner, &p.explosion).map(|(_, e)| e);
        ProjectileVisual {
            mesh: self.name(&p.mesh).map(|m| m.strip_suffix("_mesh").map(str::to_owned).unwrap_or(m)),
            trail: self.name(&p.trail_effect),
            trail_chance: p.trail_effect_chance.clamp(0, 100) as u32,
            gravity: p.gravity,
            straight: p.starting_state.starts_with("Straight"),
            time_to_live: p.time_to_live,
            detonation: explosion.as_ref().and_then(|e| self.name(&e.detonation_effect)),
            blast_radius: explosion.map_or(0.0, |e| e.blast_radius.max(e.shockwave_radius)),
            material: crate::materials::PhysicsMaterials::shared(self.archive).of(&p.material_pair),
        }
    }

    /// The projectile a standalone projectile blueprint (power shells, bombs) describes.
    pub fn projectile_blueprint(&mut self, name: &str) -> Option<ProjectileVisual> {
        let p = {
            let doc = self.file(name)?;
            PROJECTILE_CLASSES.iter().find_map(|c| doc.read_first::<raw::Projectile>(c)?.ok())
        };
        match p {
            Some(p) => Some(self.projectile(name, p)),
            // Some blueprints carry only an explosion.
            None => {
                let e: raw::Explosion = self.file(name)?.read_first("ExplosionEntityData")?.ok()?;
                Some(ProjectileVisual {
                    detonation: self.name(&e.detonation_effect),
                    blast_radius: e.blast_radius.max(e.shockwave_radius),
                    ..ProjectileVisual::default()
                })
            }
        }
    }
}

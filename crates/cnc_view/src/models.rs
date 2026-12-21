//! Renderable unit and building models built from MeshSets, with team materials and skeletons,
//! and the models the simulation's entities are drawn with (their [`Look`]).

use std::collections::HashMap;

use bevy::asset::RenderAssetUsages;
use bevy::mesh::skinning::SkinnedMeshInverseBindposes;
use bevy::prelude::*;
use bevy::render::render_resource::{Extent3d, TextureDimension, TextureFormat};

use super::players::{PlayerId, SLOTS};
use crate::anim::{self, Skeleton};
use crate::blueprint::UnitDef;
use crate::fb::Archive;
use crate::fbassets::{self, MaterialDb};
use crate::lighting::Shading;
use crate::num::Vec3n;
use crate::team_material::{FoliageMaterial, TeamExtension, TeamMaterial};
pub use cnc_sim::models::*;

pub struct Model {
    /// Path the model is cached under in the [`ModelLibrary`].
    pub key: String,
    /// Art path of the rig the mesh belongs to; animation clips are named after it.
    pub art_path: String,
    /// Mesh, one material per player in its colour (indexed by `PlayerId::index`), and whether it
    /// is skinned to `skeleton`.
    parts: Vec<(Handle<Mesh>, [Handle<TeamMaterial>; SLOTS], bool)>,
    skeleton: Option<Skeleton>,
    pub min: Vec3,
    pub max: Vec3,
}

impl Model {
    pub fn skeleton(&self) -> Option<&Skeleton> {
        self.skeleton.as_ref()
    }

    /// Each part's material for `team`, in mesh section order.
    pub fn materials(&self, team: PlayerId) -> Vec<Handle<TeamMaterial>> {
        self.parts.iter().map(|(_, mats, _)| mats[team.index()].clone()).collect()
    }

    /// The model's meshes and whether each is skinned to its skeleton.
    pub fn meshes(&self) -> impl Iterator<Item = (&Handle<Mesh>, bool)> {
        self.parts.iter().map(|(mesh, _, skinned)| (mesh, *skinned))
    }

    /// Whether any part deforms with the skeleton.
    pub fn is_skinned(&self) -> bool {
        self.parts.iter().any(|(_, _, skinned)| *skinned)
    }

    pub fn footprint_radius(&self) -> f32 {
        let extent = self.max - self.min;
        extent.x.max(extent.z) * 0.5
    }
}

/// The renderable part of a unit (meshes and joints), a child of the gameplay entity so
/// animations like construction can move it without moving the unit.
#[derive(Component)]
pub struct ModelVisual;

/// A spawned visual with a skeleton, waiting for (or driving) its animation player.
#[derive(Component)]
pub struct Rig {
    /// The model's [`ModelLibrary`] key, for its skeleton.
    pub model: String,
    /// Rig art path, which names its animation clips.
    pub art_path: String,
    /// Joint entities in skeleton bone order.
    pub joints: Vec<Entity>,
}

/// Bone that yaws with the owning unit's turret.
#[derive(Component)]
pub struct TurretBone {
    pub unit: Entity,
    pub bind: Quat,
}

/// Bone that elevates the turret's guns toward the owning unit's attack target.
#[derive(Component)]
pub struct PitchBone {
    pub unit: Entity,
    pub bind: Quat,
    /// Radians above the bind pose.
    pub pitch: f32,
}

/// Helicopter rotor, spun procedurally.
#[derive(Component)]
pub struct RotorBone {
    pub bind: Quat,
    /// Spin axis in the bone's bind frame.
    pub axis: Vec3,
    pub angle: f32,
}

/// Bone that spins with the owning unit's ground speed.
#[derive(Component)]
pub struct WheelBone {
    pub unit: Entity,
    pub bind: Quat,
    pub angle: f32,
}

/// A joint of a model part that upgrades show (`Upgrade01`...); hidden until then.
#[derive(Component)]
pub struct UpgradePart {
    pub unit: Entity,
    pub part: String,
}

/// How a section blends, from the shader its material names: `*_alphablend` sections (rotor
/// blur discs, ducted-fan blur) are translucent and seen from both sides, `*_alphatest` ones are
/// cut out, everything else is opaque.
fn alpha_for_shader(shader: &str) -> (AlphaMode, bool) {
    let name = shader.rsplit('/').next().unwrap_or(shader);
    if name.contains("alphablend") {
        (AlphaMode::Blend, true)
    } else if name.contains("alphatest") {
        (AlphaMode::Mask(0.5), true)
    } else {
        (AlphaMode::Opaque, false)
    }
}

/// Models by key, built on first use.
#[derive(Resource)]
pub struct ModelLibrary {
    models: HashMap<String, Option<Model>>,
    textures: HashMap<String, Option<Handle<Image>>>,
    default_sso: Handle<Image>,
    default_age: Handle<Image>,
    shading: Shading,
    /// Team paint colour of each player (see `Players::tints`).
    tints: [LinearRgba; SLOTS],
}

/// The colours to tint each player slot's team paint with, by [`PlayerId::index`].
pub fn tints(players: &super::players::Players) -> [LinearRgba; SLOTS] {
    std::array::from_fn(|i| {
        let [r, g, b] = players.color(PlayerId(i as u8));
        Color::srgb_u8(r, g, b).to_linear()
    })
}

/// Asset stores a model load writes into.
pub struct ModelAssets<'a> {
    pub meshes: &'a mut Assets<Mesh>,
    pub materials: &'a mut Assets<TeamMaterial>,
    pub images: &'a mut Assets<Image>,
}

impl ModelLibrary {
    pub fn new(images: &mut Assets<Image>, shading: Shading) -> Self {
        ModelLibrary {
            models: HashMap::new(),
            textures: HashMap::new(),
            // No SSO map: no specular. No age map: no team paint.
            default_sso: images.add(solid_image([0, 0, 0, 255])),
            default_age: images.add(solid_image([0, 0, 0, 255])),
            shading,
            tints: tints(&super::players::Players::default()),
        }
    }

    /// The players' team colours, for the models loaded from now on; set once the match's players
    /// are known, before anything is drawn.
    pub fn set_tints(&mut self, tints: [LinearRgba; SLOTS]) {
        self.tints = tints;
    }

    /// The model for what the rules know of one.
    pub fn of(&mut self, archive: &Archive, db: &MaterialDb, info: &ModelInfo, assets: &mut ModelAssets) -> Option<&Model> {
        if !self.models.contains_key(&info.key) {
            let model = self.build(archive, db, info, assets).map_err(|e| warn!("model {}: {e:#}", info.key)).ok();
            self.models.insert(info.key.clone(), model);
        }
        self.models[&info.key].as_ref()
    }

    /// A model by art path.
    pub fn get(&mut self, archive: &Archive, db: &MaterialDb, art_path: &str, assets: &mut ModelAssets) -> Option<&Model> {
        self.get_with(archive, db, art_path, None, assets)
    }

    /// A unit's model, using its blueprint's master skeleton when its folder has none.
    pub fn get_unit(&mut self, archive: &Archive, db: &MaterialDb, def: &UnitDef, assets: &mut ModelAssets) -> Option<&Model> {
        self.get_with(archive, db, def.art_path.as_deref()?, def.master_skeleton.as_deref(), assets)
    }

    fn get_with(&mut self, archive: &Archive, db: &MaterialDb, path: &str, master: Option<&str>, assets: &mut ModelAssets) -> Option<&Model> {
        if !self.models.contains_key(path) {
            let model = ModelInfo::load(archive, db, path, master)
                .and_then(|info| self.build(archive, db, &info, assets))
                .map_err(|e| warn!("model {path}: {e:#}"))
                .ok();
            self.models.insert(path.to_owned(), model);
        }
        self.models[path].as_ref()
    }

    /// A damage-state or debris variant of an art path, exactly `{path}_mesh`, skinned to the
    /// base model's skeleton where its vertices carry weights.
    pub fn get_variant(&mut self, archive: &Archive, db: &MaterialDb, base: &str, path: &str, assets: &mut ModelAssets) -> Option<&Model> {
        if !self.models.contains_key(path) {
            let base = self.peek(base).map(|m| ModelInfo {
                key: m.key.clone(),
                art_path: m.art_path.clone(),
                mesh: String::new(),
                skeleton: m.skeleton.clone(),
                min: Vec3n::from_vec3(m.min),
                max: Vec3n::from_vec3(m.max),
            });
            let model = ModelInfo::load_variant(archive, base.as_ref(), path)
                .ok()
                .and_then(|info| self.build(archive, db, &info, assets).map_err(|e| warn!("model {path}: {e:#}")).ok());
            self.models.insert(path.to_owned(), model);
        }
        self.models[path].as_ref()
    }

    /// An already-loaded model.
    pub fn peek(&self, key: &str) -> Option<&Model> {
        self.models.get(key).and_then(Option::as_ref)
    }

    fn texture(&mut self, archive: &Archive, images: &mut Assets<Image>, name: &str, srgb: bool) -> Option<Handle<Image>> {
        self.textures.entry(name.to_owned()).or_insert_with(|| fbassets::load_texture(archive, name, srgb).ok().map(|img| images.add(img))).clone()
    }

    fn build(&mut self, archive: &Archive, db: &MaterialDb, info: &ModelInfo, assets: &mut ModelAssets) -> anyhow::Result<Model> {
        let path = info.key.as_str();
        let dir = path.rsplit_once('/').map_or("", |(d, _)| d);
        let bound = db.mesh_textures(archive, &info.mesh).unwrap_or_default();
        let set = fbassets::load_mesh_set(archive, &info.mesh)?;
        let skins = match &info.skeleton {
            Some(_) => anim::load_section_skins(archive, &info.mesh).unwrap_or_default(),
            None => Vec::new(),
        };
        let (default_sso, default_age, shading) = (self.default_sso.clone(), self.default_age.clone(), self.shading.clone());
        let mut parts = Vec::new();
        for mut section in set.sections {
            let skinned = match skins.get(section.source_index) {
                Some(Some(skin)) => {
                    skin.apply(&mut section.mesh);
                    true
                }
                _ => false,
            };
            // Prefer the variation database binding; otherwise guess from naming conventions.
            let bound = bound.get(section.material_index).cloned().unwrap_or_default();
            let material = section.material.to_lowercase();
            let mut pick = |bound: Option<String>, suffix: &str, srgb: bool| {
                let guesses = [format!("{dir}/{material}_{suffix}"), format!("{path}_{suffix}")];
                bound.into_iter().chain(guesses).find_map(|name| self.texture(archive, assets.images, &name, srgb))
            };
            let diffuse = pick(bound.diffuse, "di", true);
            let normal = pick(bound.normal, "nm", false);
            let sso = pick(bound.sso, "sp", false).unwrap_or_else(|| default_sso.clone());
            let age = pick(bound.age, "ag", true).unwrap_or_else(|| default_age.clone());
            if diffuse.is_none() {
                warn!("{}: no diffuse texture for material {}", set.name, section.material);
            }
            let (alpha_mode, double_sided) = alpha_for_shader(&section.shader);
            let base = StandardMaterial {
                base_color_texture: diffuse,
                normal_map_texture: normal,
                // Frostbite normal maps use the DirectX green-channel convention.
                flip_normal_map_y: true,
                alpha_mode,
                double_sided,
                cull_mode: if double_sided { None } else { Some(bevy::render::render_resource::Face::Back) },
                ..default()
            };
            let materials = self.tints.map(|tint| {
                assets.materials.add(TeamMaterial { base: base.clone(), extension: TeamExtension::new(&shading, tint, sso.clone(), age.clone()) })
            });
            parts.push((assets.meshes.add(section.mesh), materials, skinned));
        }
        Ok(Model {
            key: info.key.clone(),
            art_path: info.art_path.clone(),
            parts,
            skeleton: info.skeleton.clone(),
            min: info.min.to_vec3(),
            max: info.max.to_vec3(),
        })
    }
}

pub fn plugin(app: &mut App) {
    app.add_systems(Startup, spawn_level.before(super::players::MatchSetup).after(cnc_sim::props::spawn_props))
        .add_systems(Update, attach_models.in_set(super::ViewStep::React))
        .add_systems(Update, attach_add_ons.in_set(super::ViewStep::React))
        .add_systems(Update, (aim_turrets, spin_wheels, spin_rotors, show_upgrade_parts, raise_add_ons).in_set(super::ViewStep::Presentation))
        .add_systems(Update, draw_facing.run_if(|| std::env::var_os("CNC_DEBUG_FACING").is_some()));
}

/// Turret bones follow their unit's turret, blended between ticks.
fn aim_turrets(
    fixed: Res<Time<Fixed>>,
    latest: Res<super::interpolate::ShowLatest>,
    units: Query<&super::movement::Turret>,
    mut turrets: Query<(&TurretBone, &mut Transform)>,
) {
    use std::f32::consts::{PI, TAU};
    let alpha = super::interpolate::alpha(&fixed, &latest);
    for (bone, mut tf) in &mut turrets {
        let Ok(turret) = units.get(bone.unit) else { continue };
        let (yaw, prev) = (turret.yaw.0.to_f32(), turret.prev.0.to_f32());
        let turn = (yaw - prev + PI).rem_euclid(TAU) - PI;
        tf.rotation = bone.bind * Quat::from_rotation_y(prev + turn * alpha);
    }
}

/// `CNC_DEBUG_FACING`: arrows along each unit's gameplay forward (-Z), for checking model orientation.
fn draw_facing(mut gizmos: Gizmos, units: Query<(&Transform, &super::units::Unit)>) {
    for (tf, unit) in &units {
        let from = tf.translation + Vec3::Y * 2.0;
        gizmos.arrow(from, from + tf.forward().as_vec3() * (unit.pick_radius.to_f32() + 6.0), Color::srgb(1.0, 0.0, 1.0));
    }
}

fn spin_rotors(time: Res<Time>, mut rotors: Query<(&mut RotorBone, &mut Transform)>) {
    const RATE: f32 = 25.0;
    for (mut bone, mut tf) in &mut rotors {
        bone.angle = (bone.angle + RATE * time.delta_secs()) % std::f32::consts::TAU;
        tf.rotation = bone.bind * Quat::from_axis_angle(bone.axis, bone.angle);
    }
}

fn spin_wheels(time: Res<Time>, units: Query<&super::units::Speed>, mut wheels: Query<(&mut WheelBone, &mut Transform)>) {
    const WHEEL_RADIUS: f32 = 0.6;
    for (mut bone, mut tf) in &mut wheels {
        let Ok(speed) = units.get(bone.unit) else { continue };
        bone.angle = (bone.angle - speed.0.to_f32() * time.delta_secs() / WHEEL_RADIUS) % std::f32::consts::TAU;
        tf.rotation = bone.bind * Quat::from_rotation_x(bone.angle);
    }
}

/// Upgrade parts (`Upgrade01`...) show once an upgrade has added them.
fn show_upgrade_parts(mut parts: Query<(&UpgradePart, &mut Transform)>, units: Query<(Option<&super::upgrades::Upgraded>, Has<AddOn>)>) {
    for (part, mut tf) in &mut parts {
        // Add-on models are upgrade parts themselves and always show.
        let shown = units
            .get(part.unit)
            .is_ok_and(|(upgraded, add_on)| add_on || upgraded.is_some_and(|u| u.parts.iter().any(|p| p.eq_ignore_ascii_case(&part.part))));
        let scale = if shown { Vec3::ONE } else { Vec3::ZERO };
        if tf.scale != scale {
            tf.scale = scale;
        }
    }
}

/// A holder an upgrade's add-on model is drawn on, rising `rise` metres into place.
#[derive(Component)]
pub struct AddOn {
    rise: f32,
    raised: f32,
}

/// Seconds an add-on takes to rise into place.
const ADD_ON_RISE: f32 = 3.0;

/// Draws the add-ons upgrades gave a structure (see [`AddOns`]), each as it arrives.
#[allow(clippy::too_many_arguments)]
fn attach_add_ons(
    mut commands: Commands,
    data: Res<super::GameData>,
    library: Option<ResMut<ModelLibrary>>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<TeamMaterial>>,
    mut images: ResMut<Assets<Image>>,
    mut bindposes: ResMut<Assets<SkinnedMeshInverseBindposes>>,
    units: Query<(Entity, &AddOns, &super::units::Unit, &PlayerId, Option<&Children>), Changed<AddOns>>,
    holders: Query<(), With<AddOn>>,
) {
    let Some(mut library) = library else { return };
    let mut assets = ModelAssets { meshes: &mut meshes, materials: &mut materials, images: &mut images };
    for (entity, add_ons, unit, &team, children) in &units {
        let drawn = children.into_iter().flat_map(|c| c.iter()).filter(|c| holders.contains(*c)).count();
        // The add-on's mesh is rigged to the structure's skeleton, like its damage states.
        let art = data.catalog.unit(&unit.def).and_then(|d| d.art_path.clone());
        for (blueprint, offset) in add_ons.0.iter().skip(drawn) {
            let base = art.as_deref().unwrap_or(blueprint);
            if let Some(def) = data.catalog.unit(&unit.def) {
                library.get_unit(&data.archive, &data.materials, def, &mut assets);
            }
            let Some(model) = library.get_variant(&data.archive, &data.materials, base, blueprint, &mut assets) else {
                warn!("no model for upgrade add-on {blueprint}");
                continue;
            };
            // Add-ons are authored below ground for the structure's deploy animation to raise;
            // they rise into place instead.
            let rise = if model.max.y <= 0.0 { -model.min.y } else { 0.0 };
            let holder = commands
                .spawn((AddOn { rise, raised: 0.0 }, Transform::from_translation(offset.to_vec3()), Visibility::default(), ChildOf(entity)))
                .id();
            spawn_model(&mut commands, holder, model, team, &mut bindposes);
        }
    }
}

fn raise_add_ons(time: Res<Time>, mut add_ons: Query<(&mut AddOn, &mut Transform)>) {
    for (mut a, mut tf) in &mut add_ons {
        if a.raised < a.rise {
            let step = (a.rise / ADD_ON_RISE * time.delta_secs()).min(a.rise - a.raised);
            a.raised += step;
            tf.translation.y += step;
        }
    }
}

/// The level and the model library units are drawn from; the mode script places the sides'
/// forces after this (see `mode`).
fn spawn_level(
    mut commands: Commands,
    mut meshes: ResMut<Assets<Mesh>>,
    mut team_mats: ResMut<Assets<TeamMaterial>>,
    mut foliage: ResMut<Assets<FoliageMaterial>>,
    mut images: ResMut<Assets<Image>>,
    data: Res<super::GameData>,
    view: Res<super::ViewData>,
    props: Res<cnc_sim::props::PropEntities>,
) {
    let shading = view.lighting.shading(&data.archive, &mut images);
    // CNC_STATIC_LEVEL=1: only the level's client scenery, as the original draws it with no
    // simulation running (its captures).
    let simulated = std::env::var_os("CNC_STATIC_LEVEL").is_none();
    crate::level::spawn_level(
        &mut commands,
        &mut meshes,
        &mut team_mats,
        &mut foliage,
        &mut images,
        &data.archive,
        &data.materials,
        &view.level,
        &shading,
        simulated,
        |i| props.get(i),
    );
    commands.insert_resource(ModelLibrary::new(&mut images, shading));
}

/// Draws each simulation entity with the model its [`Look`] names, replacing the one it had.
#[allow(clippy::too_many_arguments)]
pub fn attach_models(
    mut commands: Commands,
    data: Res<super::GameData>,
    infos: Res<Models>,
    library: Option<ResMut<ModelLibrary>>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<TeamMaterial>>,
    mut images: ResMut<Assets<Image>>,
    mut bindposes: ResMut<Assets<SkinnedMeshInverseBindposes>>,
    looks: Query<(Entity, &Look, Option<&Children>, Has<Visibility>), Changed<Look>>,
    visuals: Query<(), With<ModelVisual>>,
) {
    let Some(mut library) = library else { return };
    let mut assets = ModelAssets { meshes: &mut meshes, materials: &mut materials, images: &mut images };
    for (e, look, children, visible) in &looks {
        for child in children.into_iter().flat_map(|c| c.iter()).filter(|c| visuals.contains(*c)) {
            commands.entity(child).despawn();
        }
        if !visible {
            commands.entity(e).insert(Visibility::default());
        }
        match look_model(&mut library, &data, &infos, &look.key, &mut assets) {
            Some(model) => {
                spawn_model(&mut commands, e, model, look.team, &mut bindposes);
            }
            None => debug!("no model {}", look.key),
        }
    }
}

/// The model a [`Look`] names.
pub fn look_model<'a>(
    library: &'a mut ModelLibrary,
    data: &super::GameData,
    infos: &Models,
    key: &str,
    assets: &mut ModelAssets,
) -> Option<&'a Model> {
    match infos.peek(key) {
        Some(info) => library.of(&data.archive, &data.materials, info, assets),
        None => library.get(&data.archive, &data.materials, key, assets),
    }
}

/// Spawns the model in a [`ModelVisual`] child of `root` at its authored size; the model origin
/// sits on the ground at the pivot. Skinned parts get the skeleton's joints, and turret/wheel bones
/// are tagged for procedural animation. Returns the visual entity.
pub fn spawn_model(
    commands: &mut Commands,
    root: Entity,
    model: &Model,
    team: PlayerId,
    bindposes: &mut Assets<SkinnedMeshInverseBindposes>,
) -> Entity {
    spawn_parts(commands, root, model, bindposes, true, |mats| MeshMaterial3d(mats[team.index()].clone()))
}

/// Spawns the model with one shared material, no gameplay bones and no shadow: a placement
/// preview.
pub fn spawn_preview(
    commands: &mut Commands,
    root: Entity,
    model: &Model,
    bindposes: &mut Assets<SkinnedMeshInverseBindposes>,
    material: &Handle<StandardMaterial>,
) -> Entity {
    spawn_parts(commands, root, model, bindposes, false, |_| MeshMaterial3d(material.clone()))
}

/// Spawns the model uncoloured, the way the level's props are (white team colour over the age
/// map), with plain joints: a neutral map structure that gameplay animates itself. Returns the
/// visual and its joints in skeleton bone order.
pub fn spawn_neutral(
    commands: &mut Commands,
    root: Entity,
    model: &Model,
    materials: &mut Assets<TeamMaterial>,
    bindposes: &mut Assets<SkinnedMeshInverseBindposes>,
) -> (Entity, Vec<Entity>) {
    let visual = commands.spawn((ModelVisual, Transform::default(), Visibility::default(), ChildOf(root))).id();
    let joints = model.skeleton.as_ref().map(|s| s.spawn_joints(commands, visual)).unwrap_or_default();
    let skin = model.skeleton.as_ref().map(|s| s.skinned_mesh(joints.clone(), bindposes));
    for (mesh, mats, is_skinned) in &model.parts {
        let Some(mut neutral) = materials.get(&mats[0]).cloned() else { continue };
        neutral.extension.team_color = LinearRgba::WHITE;
        let mut part = commands.spawn((Mesh3d(mesh.clone()), MeshMaterial3d(materials.add(neutral)), ChildOf(visual)));
        if let (true, Some(skin)) = (is_skinned, &skin) {
            part.insert(skin.clone());
        }
    }
    (visual, joints)
}

fn spawn_parts<M: Material>(
    commands: &mut Commands,
    root: Entity,
    model: &Model,
    bindposes: &mut Assets<SkinnedMeshInverseBindposes>,
    tag_bones: bool,
    material: impl Fn(&[Handle<TeamMaterial>; SLOTS]) -> MeshMaterial3d<M>,
) -> Entity {
    let visual = commands.spawn((ModelVisual, Transform::default(), Visibility::default(), ChildOf(root))).id();
    let skinned = model.skeleton.as_ref().map(|skeleton| {
        let joints = skeleton.spawn_joints(commands, visual);
        for (i, &joint) in joints.iter().enumerate().filter(|_| tag_bones) {
            let name = skeleton.names[i].to_ascii_lowercase();
            let bind = skeleton.local[i].rotation;
            if name == "turret" {
                commands.entity(joint).insert(TurretBone { unit: root, bind });
            } else if name == "pitch" {
                commands.entity(joint).insert(PitchBone { unit: root, bind, pitch: 0.0 });
            } else if name.starts_with("wheel") {
                commands.entity(joint).insert(WheelBone { unit: root, bind, angle: 0.0 });
            } else if name.starts_with("upgrade") {
                // Upgrade add-on parts (`Upgrade01`...) stay hidden until researched.
                let part = name.split('_').next().unwrap_or(&name).to_owned();
                commands.entity(joint).insert(UpgradePart { unit: root, part });
            } else if name.contains("propellor") && !name.contains("cushion") {
                // Main rotors turn about their vertical axis, tail rotors about the side axis.
                let axis = if name.starts_with("back") { Vec3::X } else { Vec3::Y };
                commands.entity(joint).insert(RotorBone { bind, axis, angle: 0.0 });
            }
        }
        let skin = skeleton.skinned_mesh(joints.clone(), bindposes);
        if tag_bones {
            commands.entity(visual).insert(Rig { model: model.key.clone(), art_path: model.art_path.clone(), joints });
        }
        skin
    });
    for (mesh, mats, is_skinned) in &model.parts {
        let mut part = commands.spawn((Mesh3d(mesh.clone()), material(mats), ChildOf(visual)));
        if let (true, Some(skin)) = (is_skinned, &skinned) {
            part.insert(skin.clone());
        }
        // Only previews are spawned without their gameplay bones.
        if !tag_bones {
            part.insert(bevy::light::NotShadowCaster);
        }
    }
    visual
}

fn solid_image(rgba: [u8; 4]) -> Image {
    Image::new(
        Extent3d { width: 1, height: 1, depth_or_array_layers: 1 },
        TextureDimension::D2,
        rgba.to_vec(),
        TextureFormat::Rgba8Unorm,
        RenderAssetUsages::RENDER_WORLD,
    )
}

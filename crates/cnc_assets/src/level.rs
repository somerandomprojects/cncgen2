//! Multiplayer map loading: terrain heightfield and static object placements.
//!
//! Positions are in game metres, converted into Bevy space like everything else ([`crate::space`]).
//! The heightfield stays in game space.

use std::collections::HashMap;

use anyhow::{Context, Result};
use bevy::camera::visibility::VisibilityRange;
use bevy::image::{ImageAddressMode, ImageSampler, ImageSamplerDescriptor};
use bevy::mesh::skinning::{SkinnedMesh, SkinnedMeshInverseBindposes};
use bevy::prelude::{
    AlphaMode, Assets, ChildOf, Commands, Component, Entity, Handle, Image, LinearRgba, Mat4, Mesh, Mesh3d, MeshMaterial3d, Quat, StandardMaterial,
    Transform, Vec3, Vec4, Visibility, default, warn,
};

use crate::ebx::{Ebx, Value};
use crate::fb::{Archive, Guid, RES_MESH_SET};
use crate::fbassets::{self, MaterialDb};
use crate::lighting::Shading;
use crate::quality::Quality;
use crate::scatter::{self, LayerMask, ScatterInstance, ScatterMesh};
use crate::space;
use crate::team_material::{FoliageExtension, FoliageMaterial, TeamExtension, TeamMaterial};
use crate::terrain::{self, TerrainExtension, TerrainMaterial, TerrainSurface};
use crate::vegetation::VegetationTree;

const RES_HAVOK: u32 = 0x9104_3F65;

pub use crate::layout::{Landmark, Placement, PlayerRole};
pub use crate::terrain::Heightfield;

#[derive(Default, serde::Serialize, serde::Deserialize)]
pub struct LevelScene {
    pub name: String,
    pub heightfield: Heightfield,
    pub placements: Vec<Placement>,
    /// Player start camera targets indexed by start point, Bevy space.
    pub start_positions: Vec<Vec3>,
    /// Horizontal direction each start camera looks in, Bevy space, indexed like `start_positions`.
    pub start_views: Vec<Vec3>,
    /// The level description's player roles (`RtsScriptSupportLevelDecriptionComponent.PlayerRoles`).
    pub roles: Vec<PlayerRole>,
    pub landmarks: Vec<Landmark>,
    /// Colour map and material layers of the terrain.
    pub terrain: TerrainSurface,
    /// Ambient effect blueprints placed in the layers (`EffectReferenceObjectData` with `AutoStart`):
    /// smoke, fires, birds, blowing rubbish.
    pub effects: Vec<(String, Transform)>,
    /// Meshes the terrain scatters, and their instances.
    pub scatter_meshes: Vec<ScatterMesh>,
    pub scatter: Vec<ScatterInstance>,
    /// Roads, tracks and ground markings.
    pub decals: crate::decals::DecalSet,
    /// Static model group meshes drawn as decals, in the game's draw order.
    pub mesh_decals: Vec<MeshDecal>,
}

/// A mesh drawn into the decal pass, e.g. an oil stain quad.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct MeshDecal {
    /// MeshSet resource name.
    pub mesh: String,
    /// Bevy-space world transform.
    pub transform: Transform,
    /// The material's `Opacity`, scaling the diffuse alpha.
    pub opacity: f32,
}

/// Frostbite `LinearTransform` (rows right/up/forward/trans) in Bevy space.
pub(crate) fn linear_transform(v: &Value) -> Option<Mat4> {
    space::ebx_transform(v)
}

fn to_transform(m: Mat4) -> Transform {
    Transform::from_matrix(m)
}

/// Maps EBX file GUIDs to names for the art and level partitions.
struct GuidIndex(HashMap<Guid, String>);

impl GuidIndex {
    fn build(archive: &Archive, level_dir: &str) -> Self {
        let names = archive
            .ebx
            .keys()
            .filter(|n| n.starts_with("_rts/art/") || n.starts_with(level_dir))
            .filter_map(|n| {
                let d = archive.read_ebx(n).ok()?;
                Some((crate::ebx::file_guid(&d).ok()?, n.clone()))
            })
            .collect();
        GuidIndex(names)
    }

    fn import<'a>(&'a self, ebx: &Ebx, v: Option<&Value>) -> Option<&'a str> {
        let Some(Value::Import(i)) = v else { return None };
        self.0.get(&ebx.imports.get(*i)?.0).map(String::as_str)
    }
}

/// Mesh entity of a blueprint, relative to the blueprint origin.
#[derive(Clone)]
struct BlueprintMesh {
    mesh: String,
    local: Mat4,
    /// The simulation creates it ([`simulation_entity`]).
    simulated: bool,
    /// A client prop that destroys itself when it touches the terrain
    /// (`RtsClientDestructiblePropData.TriggerDestructionOnTerrainCollision`).
    breaks_on_terrain: bool,
    tree: Option<VegetationTree>,
}

/// Whether a level object whose mesh sits on an entity of this type is the simulation's: civilian
/// structures (garrisonable shanties, oil wells) and server-side breakable models (boarded walls,
/// sheds, wrecks; `RtsServerDestructiblePropData`) carry network ids and exist once the server's
/// game creates them. Client props (`RtsBangerEntityData` with `RtsClientDestructiblePropData`:
/// fences, barriers, crates) and static meshes are the client's own.
pub fn simulation_entity(entity_type: &str) -> bool {
    matches!(entity_type, "RtsStructureEntityData" | "RtsBreakableModelEntityData")
}

struct Resolver<'a> {
    archive: &'a Archive,
    guids: GuidIndex,
    blueprints: HashMap<String, Option<BlueprintMesh>>,
}

impl Resolver<'_> {
    /// The first entity with a `Mesh` is the intact model; nested references are debris/husks.
    fn blueprint_mesh(&mut self, name: &str) -> Option<BlueprintMesh> {
        if let Some(hit) = self.blueprints.get(name) {
            return hit.clone();
        }
        let found = (|| {
            let bp = Ebx::parse(&self.archive.read_ebx(name).ok()?).ok()?;
            let breaks_on_terrain = bp.instances.iter().any(|i| {
                i.type_name == "RtsClientDestructiblePropData"
                    && i.value.field("TriggerDestructionOnTerrainCollision").and_then(Value::as_bool).unwrap_or(false)
            });
            let tree = bp
                .instances
                .iter()
                .find(|i| i.type_name == "VegetationTreeEntityData")
                .and_then(|i| VegetationTree::decode(&i.value, |v| self.guids.import(&bp, Some(v)).map(str::to_owned)));
            bp.instances.iter().find_map(|i| {
                let mesh = self.guids.import(&bp, i.value.field("Mesh"))?;
                if !self.archive.res.get(mesh).is_some_and(|r| r.res_type == RES_MESH_SET) {
                    return None;
                }
                let local = i.value.field("Transform").and_then(linear_transform).unwrap_or(Mat4::IDENTITY);
                Some(BlueprintMesh {
                    mesh: mesh.to_owned(),
                    local,
                    simulated: simulation_entity(&i.type_name),
                    breaks_on_terrain,
                    tree: tree.clone(),
                })
            })
        })();
        self.blueprints.insert(name.to_owned(), found.clone());
        found
    }
}

/// Whether a mesh (its Bevy-space local points) placed at `transform` reaches down to the
/// terrain: some point within the physics' contact distance (5 cm) of the ground or below it.
fn rests_on_terrain(points: impl IntoIterator<Item = Vec3>, transform: &Transform, hf: &Heightfield) -> bool {
    const CONTACT: f32 = 0.05;
    points.into_iter().map(|p| transform.transform_point(p)).any(|p| p.y <= hf.height_at_bevy(p.x, p.z) + CONTACT)
}

/// Static model group instances have no transforms in EBX; they survive only as the
/// `hkpExtendedMeshShape` subparts of the group's physics, keyed by physics part index.
fn havok_part_transforms(d: &[u8]) -> HashMap<u32, Mat4> {
    const SUBPART_TAG: [u8; 4] = [0x0B, 0x00, 0x12, 0x00];
    let f = |o: usize| f32::from_le_bytes(d[o..o + 4].try_into().unwrap());
    let u = |o: usize| u32::from_le_bytes(d[o..o + 4].try_into().unwrap());
    let mut parts = HashMap::new();
    let mut o = 0;
    while o + 64 <= d.len() {
        let is_subpart = d[o..o + 4] == SUBPART_TAG && d[o + 4..o + 16].iter().all(|&b| b == 0) && {
            let count = u(o + 0x18);
            count > 0 && u(o + 0x1C) == count | 0x8000_0000
        };
        if is_subpart {
            let q = Quat::from_xyzw(f(o + 0x20), f(o + 0x24), f(o + 0x28), f(o + 0x2C));
            if (q.length_squared() - 1.0).abs() < 1e-3 {
                let t = Vec3::new(f(o + 0x30), f(o + 0x34), f(o + 0x38));
                let m = Mat4::from_rotation_translation(space::quat(q).normalize(), space::vec3(t));
                parts.entry(u(o + 0x10)).or_insert(m);
            }
        }
        o += 16;
    }
    parts
}

/// `level` is the LevelData partition, e.g. `levels/mp/pvp/dm_kapukai_1v1_jks/dm_kapukai_1v1_jks`.
pub fn load_level(archive: &Archive, level: &str) -> Result<LevelScene> {
    let level_dir = level.rsplit_once('/').map_or(level, |(d, _)| d);
    let data = Ebx::parse(&archive.read_ebx(level)?).with_context(|| format!("parsing {level}"))?;
    let guids = GuidIndex::build(archive, level_dir);

    let terrain_name = archive
        .res
        .iter()
        .find(|(n, e)| e.res_type == terrain::RES_STREAMING_TREE && n.starts_with(level_dir))
        .map(|(n, _)| n.clone())
        .with_context(|| format!("no terrain streaming tree under {level_dir}"))?;
    let (heightfield, terrain, masks) = terrain::load_terrain(archive, &terrain_name)?;
    let (scatter_meshes, scatter) = scatter_terrain(archive, &terrain_name, &heightfield, &masks)?;
    let decals = crate::decals::load(archive, &terrain_name)?;

    let mut resolver = Resolver { archive, guids, blueprints: HashMap::new() };
    let mut placements = Vec::new();
    let mut landmarks = Vec::new();
    let mut effects = Vec::new();
    let mut starts: Vec<(i64, Mat4)> = Vec::new();

    let layer_prefix = format!("{level}/layer");
    let mut layers: Vec<&String> = archive.ebx.keys().filter(|n| n.starts_with(&layer_prefix)).collect();
    layers.sort();
    for layer in layers {
        let part = Ebx::parse(&archive.read_ebx(layer)?).with_context(|| format!("parsing {layer}"))?;
        for i in &part.instances {
            let v = &i.value;
            if let (Some(start), Some(t)) = (v.field("StartPoint").and_then(Value::as_i64), v.field("Transform").and_then(linear_transform)) {
                starts.push((start, t));
                continue;
            }
            let Some(world) = v.field("BlueprintTransform").and_then(linear_transform) else { continue };
            let Some(blueprint) = resolver.guids.import(&part, v.field("Blueprint")).map(str::to_owned) else {
                continue;
            };
            if i.type_name == "EffectReferenceObjectData" {
                let on = |name: &str| v.field(name).and_then(Value::as_bool).unwrap_or(false);
                if on("AutoStart") && !on("Excluded") {
                    effects.push((blueprint, to_transform(world)));
                }
                continue;
            }
            let owner = v
                .field("OwnedBy")
                .filter(|o| o.enum_name().is_some_and(|n| n.starts_with("StartPointID_")))
                .and_then(Value::as_i64)
                .map(|i| i as usize);
            if layer.ends_with("_design") || owner.is_some() {
                let (_, rotation, position) = world.to_scale_rotation_translation();
                landmarks.push(Landmark { blueprint: blueprint.clone(), position, rotation, owner });
            }
            // A player's objects are theirs to place as units, not scenery.
            if owner.is_some() {
                continue;
            }
            if let Some(b) = resolver.blueprint_mesh(&blueprint) {
                let transform = to_transform(world * b.local);
                // Such a prop placed on the ground breaks as soon as the client's physics starts;
                // the game never shows it.
                if b.breaks_on_terrain {
                    let points = fbassets::mesh_triangles(archive, &b.mesh).unwrap_or_default().into_iter().flatten();
                    if rests_on_terrain(points, &transform, &heightfield) {
                        continue;
                    }
                }
                placements.push(Placement { mesh: b.mesh, transform, blueprint: Some(blueprint), simulated: b.simulated, tree: b.tree });
            }
        }
    }

    // Static model groups: member meshes with transforms recovered from the group physics.
    let physics =
        archive.res.iter().find(|(n, e)| e.res_type == RES_HAVOK && n.starts_with(level) && n.contains("staticmodelgroup")).map(|(n, _)| n.clone());
    let parts = match &physics {
        Some(name) => havok_part_transforms(&archive.read_res(name)?.1),
        None => HashMap::new(),
    };
    let mut mesh_decals = Vec::new();
    for group in data.instances.iter().filter_map(|i| i.value.field("MemberDatas")) {
        for member in group.items() {
            let Some(mesh) = resolver.guids.import(&data, member.field("MeshAsset")) else { continue };
            if !archive.res.get(mesh).is_some_and(|r| r.res_type == RES_MESH_SET) {
                continue;
            }
            let count = member.field("InstanceCount").and_then(Value::as_i64).unwrap_or(0);
            let per = member.field("PhysicsPartCountPerInstance").and_then(Value::as_i64).unwrap_or(1);
            let first = member.field("PhysicsPartRange").and_then(|r| r.field("First")).and_then(Value::as_i64).filter(|&f| f != u32::MAX as i64);
            // Members without collision (decals, some props) have an empty physics range; their
            // placements are the member's own `InstanceTransforms` (empty for the others).
            let Some(first) = first else {
                let transforms = member.field("InstanceTransforms").map_or(&[][..], Value::items).iter().filter_map(linear_transform);
                match mesh_decal_opacity(archive, &resolver.guids, mesh) {
                    Some(opacity) => {
                        mesh_decals.extend(transforms.map(|m| MeshDecal { mesh: mesh.to_owned(), transform: to_transform(m), opacity }));
                    }
                    None => placements.extend(transforms.map(|m| Placement {
                        mesh: mesh.to_owned(),
                        transform: to_transform(m),
                        blueprint: None,
                        simulated: false,
                        tree: None,
                    })),
                }
                continue;
            };
            for k in 0..count {
                let Some(m) = parts.get(&((first + k * per) as u32)) else { continue };
                placements.push(Placement { mesh: mesh.to_owned(), transform: to_transform(*m), blueprint: None, simulated: false, tree: None });
            }
        }
    }

    starts.sort_by_key(|(i, _)| *i);
    let roles = player_roles(archive, &resolver.guids, &data);
    Ok(LevelScene {
        name: level.to_owned(),
        heightfield,
        placements,
        start_positions: starts.iter().map(|(_, t)| t.w_axis.truncate()).collect(),
        // Start points are `RtsCameraEntityData`. A game camera looks against its `forward`, which
        // is along the converted frame's +Z.
        start_views: starts.iter().map(|(_, t)| t.z_axis.truncate().with_y(0.0).normalize_or(Vec3::Z)).collect(),
        roles,
        landmarks,
        terrain,
        effects,
        scatter_meshes,
        scatter,
        decals,
        mesh_decals,
    })
}

/// The `Opacity` of a mesh whose material draws it as a decal (`props_decal`): such a mesh goes
/// into the decal pass rather than the G-buffer.
fn mesh_decal_opacity(archive: &Archive, guids: &GuidIndex, mesh: &str) -> Option<f32> {
    let asset = Ebx::parse(&archive.read_ebx(mesh).ok()?).ok()?;
    let shader = asset.instances_of("MeshMaterial").find_map(|m| m.value.field("Shader"))?;
    if !guids.import(&asset, shader.field("Shader")).is_some_and(|s| s.ends_with("/props_decal")) {
        return None;
    }
    let opacity = shader
        .field("VectorParameters")?
        .items()
        .iter()
        .find(|p| p.field("ParameterName").and_then(Value::as_str) == Some("Opacity"))
        .and_then(|p| p.field("Value")?.field("x")?.as_f32());
    Some(opacity.unwrap_or(1.0))
}

/// The player roles the level data's description component lists (its type name is misspelt in
/// the data), each read from its `RtsPlayerRole` asset.
fn player_roles(archive: &Archive, guids: &GuidIndex, data: &Ebx) -> Vec<PlayerRole> {
    let Some(description) = data.instances.iter().find(|i| i.type_name == "RtsScriptSupportLevelDecriptionComponent") else {
        return Vec::new();
    };
    let Some(list) = description.value.field("PlayerRoles") else { return Vec::new() };
    let mut roles: Vec<PlayerRole> = list
        .items()
        .iter()
        .filter_map(|item| {
            let name = guids.import(data, Some(item))?;
            let ebx = Ebx::parse(&archive.read_ebx(name).ok()?).ok()?;
            let role = ebx.instances.iter().find(|i| i.type_name == "RtsPlayerRole")?;
            let v = &role.value;
            Some(PlayerRole {
                name: v.field("Name").and_then(Value::as_str).unwrap_or(name).to_owned(),
                role: v.field("Role").and_then(Value::as_str).unwrap_or_default().to_owned(),
                start: usize::try_from(v.field("StartPoint")?.as_i64()?).ok()?,
            })
        })
        .collect();
    roles.sort_by_key(|r| r.start);
    roles
}

/// The terrain's mesh scattering, from the `.visual` beside its streaming tree. Meshes that don't
/// ship are left out.
fn scatter_terrain(
    archive: &Archive,
    tree: &str,
    hf: &Heightfield,
    masks: &terrain::ScatterMasks,
) -> Result<(Vec<ScatterMesh>, Vec<ScatterInstance>)> {
    let visual = format!("{}.visual", tree.trim_end_matches(".streamingtree"));
    if !archive.res.get(&visual).is_some_and(|e| e.res_type == scatter::RES_TERRAIN_VISUAL) {
        return Ok(Default::default());
    }
    let (_, d) = archive.read_res(&visual)?;
    let layers = scatter::parse_visual(&d).with_context(|| format!("parsing {visual}"))?;
    let mut meshes: Vec<ScatterMesh> = Vec::new();
    let mut ids: Vec<Vec<u16>> = Vec::new();
    let mut kept = Vec::new();
    for mut layer in layers {
        layer.meshes.retain(|m| archive.res.get(&m.mesh).is_some_and(|r| r.res_type == RES_MESH_SET));
        ids.push(
            layer
                .meshes
                .iter()
                .map(|m| {
                    let at = meshes.iter().position(|k| k == m).unwrap_or_else(|| {
                        meshes.push(m.clone());
                        meshes.len() - 1
                    });
                    at as u16
                })
                .collect(),
        );
        kept.push(layer);
    }
    let masks: Vec<LayerMask> = masks.0.iter().map(|(layer, mask)| LayerMask { layer: *layer, mask }).collect();
    Ok((meshes, scatter::scatter(hf, &kept, &masks, &ids)))
}

/// A prop section's mesh and its material: terrain scatter sways in the wind.
type ModelPart = (Handle<Mesh>, PropMaterial);

#[derive(Clone)]
enum PropMaterial {
    Solid(Handle<TeamMaterial>),
    Foliage(Handle<FoliageMaterial>),
}

/// How a mesh is drawn. Only the terrain's mesh scatter sways in the shader: `windParams` is in
/// none of the game's prop shaders, so placed bushes and trees hold still, and destructible
/// trees move by their bones ([`crate::vegetation`]).
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Draw {
    Solid,
    Sway,
    Skinned,
}

/// A placed destructible tree, on its root entity: its data and its bone entities (children of
/// the root, in the data's bone order, in their base pose), which skin its mesh.
#[derive(Component)]
pub struct PlacedTree {
    pub tree: VegetationTree,
    pub joints: Vec<Entity>,
}

/// Marker on the root entity of a spawned level.
#[derive(Component)]
pub struct Level;

/// A level object placed from a blueprint (gameplay can make breakable props of these).
#[derive(Component)]
pub struct PlacedBlueprint(pub String);

/// Substrings of material names whose diffuse alpha is a cut-out mask.
const CUTOUT_HINTS: &[&str] = &["leaf", "leaves", "foliage", "bush", "grass", "branch", "alpha", "fence", "net", "wire"];

/// Spawns terrain and all placements under one `Level` root. Meshes and textures are shared.
/// Placements the simulation already stands for (breakable props and trees, by index in
/// `scene.placements`) are drawn on its entities, `existing`, rather than on new ones.
/// Props use the unit material (with no team paint), lit by `shading`; terrain scatter its swaying variant,
/// destructible trees their skinned meshes on bone entities ([`PlacedTree`]).
/// `simulated` false leaves out the placements the game's simulation creates ([`Placement::simulated`]).
#[allow(clippy::too_many_arguments)]
pub fn spawn_level(
    commands: &mut Commands,
    meshes: &mut Assets<Mesh>,
    materials: &mut Assets<TeamMaterial>,
    foliage: &mut Assets<FoliageMaterial>,
    images: &mut Assets<Image>,
    archive: &Archive,
    material_db: &MaterialDb,
    scene: &LevelScene,
    shading: &Shading,
    simulated: bool,
    existing: impl Fn(usize) -> Option<Entity>,
) -> Entity {
    let root = commands.spawn((Level, Transform::default(), Visibility::default())).id();
    spawn_terrain(commands, meshes, images, archive, material_db, scene, root, shading);

    // Props without an SSO map have no specular; without an age map, no paint.
    let black = images.add(terrain::solid_image([0, 0, 0, 255]));
    let mut textures: HashMap<String, Option<Handle<Image>>> = HashMap::new();
    let mut texture = |name: &str, srgb: bool| -> Option<Handle<Image>> {
        textures
            .entry(name.to_owned())
            .or_insert_with(|| {
                let mut image = fbassets::load_texture(archive, name, srgb).ok()?;
                image.sampler = ImageSampler::Descriptor(ImageSamplerDescriptor {
                    address_mode_u: ImageAddressMode::Repeat,
                    address_mode_v: ImageAddressMode::Repeat,
                    ..ImageSamplerDescriptor::linear()
                });
                Some(images.add(image))
            })
            .clone()
    };

    // Keyed by mesh and drawing: a mesh can be both a placed prop and terrain scatter.
    let mut models: HashMap<(String, Draw), Vec<ModelPart>> = HashMap::new();
    let mut model = |name: &str, draw: Draw| -> Vec<ModelPart> {
        models
            .entry((name.to_owned(), draw))
            .or_insert_with(|| {
                let Ok(set) = fbassets::load_mesh_set(archive, name) else {
                    warn!("cannot load {name}");
                    return Vec::new();
                };
                let skins = if draw == Draw::Skinned { crate::anim::load_section_skins(archive, name).unwrap_or_default() } else { Vec::new() };
                let bound = material_db.mesh_textures(archive, name).unwrap_or_default();
                let dir = name.rsplit_once('/').map_or("", |(d, _)| d);
                let stem = name.trim_end_matches("_mesh");
                set.sections
                    .into_iter()
                    .map(|section| {
                        let t = bound.get(section.material_index).cloned().unwrap_or_default();
                        let guesses = [format!("{dir}/{}_di", section.material.to_lowercase()), format!("{stem}_di")];
                        let diffuse = t.diffuse.into_iter().chain(guesses).find_map(|n| texture(&n, true));
                        let lower = section.material.to_lowercase();
                        // The material's shader says how it blends; meshes that name none fall back to
                        // material-name hints.
                        let shader = section.shader.rsplit('/').next().unwrap_or_default();
                        let blend = shader.contains("alphablend");
                        let cutout = !blend && (shader.contains("alphatest") || CUTOUT_HINTS.iter().any(|h| lower.contains(h)));
                        let base = StandardMaterial {
                            base_color_texture: diffuse,
                            normal_map_texture: t.normal.and_then(|n| texture(&n, false)),
                            // Frostbite normal maps use the DirectX green-channel convention.
                            flip_normal_map_y: true,
                            alpha_mode: if blend {
                                AlphaMode::Blend
                            } else if cutout {
                                AlphaMode::Mask(0.5)
                            } else {
                                AlphaMode::Opaque
                            },
                            double_sided: cutout || blend,
                            cull_mode: if cutout || blend { None } else { Some(bevy::render::render_resource::Face::Back) },
                            ..default()
                        };
                        let sso = t.sso.and_then(|n| texture(&n, false)).unwrap_or_else(|| black.clone());
                        let age = t.age.and_then(|n| texture(&n, true)).unwrap_or_else(|| black.clone());
                        let extension = TeamExtension::new(shading, LinearRgba::WHITE, sso, age);
                        let material = if draw == Draw::Sway {
                            PropMaterial::Foliage(foliage.add(FoliageMaterial { base, extension: FoliageExtension::new(extension, shading.wind) }))
                        } else {
                            PropMaterial::Solid(materials.add(TeamMaterial { base, extension }))
                        };
                        let mut mesh = section.mesh;
                        if let Some(Some(skin)) = skins.get(section.source_index) {
                            skin.apply(&mut mesh);
                        }
                        (meshes.add(mesh), material)
                    })
                    .collect()
            })
            .clone()
    };
    let mut skinned: Vec<(Entity, String, VegetationTree, Vec<Entity>)> = Vec::new();
    for (index, placement) in scene.placements.iter().enumerate().filter(|(_, p)| simulated || !p.simulated) {
        let parts = model(&placement.mesh, if placement.tree.is_some() { Draw::Skinned } else { Draw::Solid });
        if parts.is_empty() {
            continue;
        }
        let parent = match existing(index) {
            Some(e) => commands.entity(e).insert(Visibility::default()).id(),
            None => commands.spawn((placement.transform, Visibility::default(), ChildOf(root))).id(),
        };
        if let Some(blueprint) = &placement.blueprint {
            commands.entity(parent).insert(PlacedBlueprint(blueprint.clone()));
        }
        let joints: Vec<Entity> = match &placement.tree {
            Some(tree) => {
                let mut joints: Vec<Entity> = Vec::with_capacity(tree.base_pose.len());
                for (b, pose) in tree.base_pose.iter().enumerate() {
                    let up = tree.parents[b].map_or(parent, |p| joints[p]);
                    joints.push(commands.spawn((*pose, Visibility::default(), ChildOf(up))).id());
                }
                commands.entity(parent).insert(PlacedTree { tree: tree.clone(), joints: joints.clone() });
                joints
            }
            None => Vec::new(),
        };
        for (mesh, material) in parts.iter() {
            let mut part = commands.spawn((Mesh3d(mesh.clone()), ChildOf(parent)));
            match material {
                PropMaterial::Solid(m) => part.insert(MeshMaterial3d(m.clone())),
                PropMaterial::Foliage(m) => part.insert(MeshMaterial3d(m.clone())),
            };
            if let Some(tree) = &placement.tree {
                skinned.push((part.id(), placement.mesh.clone(), tree.clone(), joints.clone()));
            }
        }
    }
    // Inverse bind poses need their asset store, which only the world hands out here.
    commands.queue(move |world: &mut bevy::prelude::World| {
        let mut bindposes = world.resource_mut::<Assets<SkinnedMeshInverseBindposes>>();
        let mut by_mesh: HashMap<String, Handle<SkinnedMeshInverseBindposes>> = HashMap::new();
        let skins: Vec<(Entity, SkinnedMesh)> = skinned
            .into_iter()
            .map(|(part, mesh, tree, joints)| {
                let inverse = by_mesh
                    .entry(mesh)
                    .or_insert_with(|| {
                        let pose = tree.model_pose(&[]);
                        bindposes.add(SkinnedMeshInverseBindposes::from(pose.iter().map(|m| Mat4::from(*m).inverse()).collect::<Vec<_>>()))
                    })
                    .clone();
                (part, SkinnedMesh { inverse_bindposes: inverse, joints })
            })
            .collect();
        for (part, skin) in skins {
            world.entity_mut(part).insert(skin);
        }
    });

    // Terrain scatter: every instance the quality preset keeps is drawn with the scatter shader's
    // sway (`wind.wesl`) and fades out (dithered) towards the mesh's cull distance. Bevy batches
    // the instances.
    let quality = Quality::from_env();
    // The game draws every instance into its shadow cascades too, a forest's canopy included.
    let scatter_parts: Vec<(Vec<ModelPart>, VisibilityRange)> = scene
        .scatter_meshes
        .iter()
        .map(|m| {
            let range = VisibilityRange { start_margin: 0.0..0.0, end_margin: m.cull_distance * m.fade_start..m.cull_distance, use_aabb: false };
            (model(&m.mesh, Draw::Sway), range)
        })
        .collect();
    let kept: Vec<&ScatterInstance> = scene.scatter.iter().filter(|i| scene.scatter_meshes[usize::from(i.mesh)].keeps(i, quality)).collect();
    bevy::log::info!("terrain scatter: {} instances of {} meshes ({quality:?})", kept.len(), scene.scatter_meshes.len());
    let scatter_root = commands.spawn((ScatterRoot, Transform::default(), Visibility::default(), ChildOf(root))).id();
    for instance in kept {
        let (parts, range) = &scatter_parts[usize::from(instance.mesh)];
        for (mesh, material) in parts {
            let mut part = commands.spawn((Mesh3d(mesh.clone()), instance.transform, range.clone(), ChildOf(scatter_root)));
            match material {
                PropMaterial::Solid(m) => part.insert(MeshMaterial3d(m.clone())),
                PropMaterial::Foliage(m) => part.insert(MeshMaterial3d(m.clone())),
            };
        }
    }
    root
}

/// Parent of the terrain's scattered meshes.
#[derive(Component)]
pub struct ScatterRoot;

/// Spawns the terrain tiles and lakes under `root`. The terrain material needs [`terrain::TerrainMaterialPlugin`];
/// without it the tiles fall back to a plain material showing only the colour map.
#[allow(clippy::too_many_arguments)]
fn spawn_terrain(
    commands: &mut Commands,
    meshes: &mut Assets<Mesh>,
    images: &mut Assets<Image>,
    archive: &Archive,
    material_db: &MaterialDb,
    scene: &LevelScene,
    root: Entity,
    shading: &Shading,
) {
    let surface = &scene.terrain;
    let color_map = images.add(surface.color_image());
    // Stand-ins for textures that fail to load: mid grey, "first texture only" mask, flat normal.
    let grey = images.add(terrain::solid_image([128, 128, 128, 255]));
    let black = images.add(terrain::solid_image([0, 0, 0, 255]));
    let flat = images.add(terrain::solid_image([128, 128, 255, 255]));
    let mut texture = |name: &str, srgb: bool, fallback: &Handle<Image>| -> Handle<Image> {
        match fbassets::load_texture(archive, name, srgb) {
            Ok(mut image) => {
                image.sampler = terrain::tiling_sampler();
                images.add(image)
            }
            Err(e) => {
                warn!("terrain texture {name}: {e:#}");
                fallback.clone()
            }
        }
    };
    // Each layer's textures; a missing B repeats A, a missing mask shows A only, unused slots are grey.
    let mut layers: Vec<_> = surface
        .layers
        .iter()
        .take(terrain::MAX_LAYERS)
        .map(|l| {
            let a = texture(&l.diffuse_a, true, &grey);
            let b = l.diffuse_b.as_deref().map_or_else(|| a.clone(), |n| texture(n, true, &grey));
            let mask = l.mask.as_deref().map_or_else(|| black.clone(), |m| texture(m, false, &black));
            let na = l.normal_a.as_deref().map_or_else(|| flat.clone(), |n| texture(n, false, &flat));
            let nb = l.normal_b.as_deref().map_or_else(|| na.clone(), |n| texture(n, false, &flat));
            (a, b, mask, na, nb)
        })
        .collect();
    layers.resize(terrain::MAX_LAYERS, (grey.clone(), grey.clone(), black.clone(), flat.clone(), flat.clone()));
    let [opacity0, opacity1] = surface.opacity_images().map(|w| images.add(w));
    let (decals, decal_targets) = crate::decals::prepare(archive, &scene.decals, &scene.mesh_decals, material_db, &scene.heightfield, images);
    commands.insert_resource(decals);
    commands.insert_resource(decal_targets.clone());
    crate::water::spawn_lakes(commands, meshes, images, archive, &scene.decals.lakes, shading, root);
    let extension = Some(TerrainExtension {
        color_bounds: TerrainSurface::color_bounds(&scene.heightfield),
        tiling: std::array::from_fn(|i| {
            surface.layers.get(i).map_or(Vec4::ONE, |l| Vec4::new(l.tiling[0], l.tiling[1], l.tiling[2], l.mask_channel as f32))
        }),
        map_texels: Vec4::new(scene.heightfield.size as f32, 0.0, 0.0, 0.0),
        light: shading.light,
        color_map: color_map.clone(),
        opacity0,
        opacity1,
        layer0_a: layers[0].0.clone(),
        layer0_b: layers[0].1.clone(),
        layer0_mask: layers[0].2.clone(),
        layer0_normal_a: layers[0].3.clone(),
        layer0_normal_b: layers[0].4.clone(),
        layer1_a: layers[1].0.clone(),
        layer1_b: layers[1].1.clone(),
        layer1_mask: layers[1].2.clone(),
        layer1_normal_a: layers[1].3.clone(),
        layer1_normal_b: layers[1].4.clone(),
        layer2_a: layers[2].0.clone(),
        layer2_b: layers[2].1.clone(),
        layer2_mask: layers[2].2.clone(),
        layer2_normal_a: layers[2].3.clone(),
        layer2_normal_b: layers[2].4.clone(),
        layer3_a: layers[3].0.clone(),
        layer3_b: layers[3].1.clone(),
        layer3_mask: layers[3].2.clone(),
        layer3_normal_a: layers[3].3.clone(),
        layer3_normal_b: layers[3].4.clone(),
        layer4_a: layers[4].0.clone(),
        layer4_b: layers[4].1.clone(),
        layer4_mask: layers[4].2.clone(),
        layer4_normal_a: layers[4].3.clone(),
        layer4_normal_b: layers[4].4.clone(),
        layer5_a: layers[5].0.clone(),
        layer5_b: layers[5].1.clone(),
        layer5_mask: layers[5].2.clone(),
        layer5_normal_a: layers[5].3.clone(),
        layer5_normal_b: layers[5].4.clone(),
        decal_normal: decal_targets.normal.clone(),
        decal_albedo: decal_targets.albedo.clone(),
    });

    let tiles: Vec<Entity> = scene
        .heightfield
        .tile_meshes()
        .into_iter()
        .map(|mesh| commands.spawn((Mesh3d(meshes.add(mesh)), Transform::default(), ChildOf(root))).id())
        .collect();
    // The material type is registered by a plugin the caller may not have added; pick at apply time.
    commands.queue(move |world: &mut bevy::prelude::World| {
        let terrain_material = extension.and_then(|extension| {
            let mut materials = world.get_resource_mut::<Assets<TerrainMaterial>>()?;
            Some(materials.add(TerrainMaterial { base: StandardMaterial::default(), extension }))
        });
        match terrain_material {
            Some(material) => {
                for tile in tiles {
                    world.entity_mut(tile).insert(MeshMaterial3d(material.clone()));
                }
            }
            None => {
                let material = world.resource_mut::<Assets<StandardMaterial>>().add(StandardMaterial {
                    base_color_texture: Some(color_map),
                    perceptual_roughness: 0.95,
                    ..default()
                });
                for tile in tiles {
                    world.entity_mut(tile).insert(MeshMaterial3d(material.clone()));
                }
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::prelude::Vec2;

    /// A 1 m crate's corners, its base on its origin.
    fn crate_corners() -> Vec<Vec3> {
        (0..8).map(|i| Vec3::new((i & 1) as f32 - 0.5, ((i >> 1) & 1) as f32, ((i >> 2) & 1) as f32 - 0.5)).collect()
    }

    #[test]
    fn only_props_reaching_the_ground_rest_on_it() {
        let hf = Heightfield { origin: Vec2::new(-200.0, -200.0), cell: 1.0, size: 401, heights: vec![20.0; 401 * 401] };
        // KapuKai's glob_cpc_constructionmaterial_12 at game (−78.03, 20.0003, −20.34), tilted by
        // its `up` (0.057, 0.998, 0.031).
        let tilt = Quat::from_rotation_arc(Vec3::Y, space::vec3(Vec3::new(0.057, 0.998, 0.031)).normalize());
        let on_ground = Transform::from_translation(space::vec3(Vec3::new(-78.03, 20.0003, -20.34))).with_rotation(tilt);
        assert!(rests_on_terrain(crate_corners(), &on_ground, &hf));
        // Within the 5 cm contact distance.
        let hovering = Transform::from_translation(space::vec3(Vec3::new(-78.03, 20.04, -20.34)));
        assert!(rests_on_terrain(crate_corners(), &hovering, &hf));
        // 6 cm up it clears the ground level, but its tilt dips a corner 3 cm.
        let raised = |rotation: Quat| Transform::from_translation(space::vec3(Vec3::new(-78.03, 20.06, -20.34))).with_rotation(rotation);
        assert!(!rests_on_terrain(crate_corners(), &raised(Quat::IDENTITY), &hf));
        assert!(rests_on_terrain(crate_corners(), &raised(tilt), &hf));
        // Its stacked copies sit 2.15 m up, on the server breakable underneath.
        let stacked = Transform::from_translation(space::vec3(Vec3::new(-78.03, 22.15, -20.34))).with_rotation(tilt);
        assert!(!rests_on_terrain(crate_corners(), &stacked, &hf));
    }
}

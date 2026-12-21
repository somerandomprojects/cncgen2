//! Visual effects from the game's own particle emitters, and what happens when units die:
//! the blueprint's detonation effect, a lingering husk, and debris flung from the wreck.
//!
//! Emitters are `EmitterDocument`s: a template (alive limit, lifetime, emissive, alignment, whether
//! particles ride their source) plus a chain of spawn and update processors: rate, size, speed,
//! direction and position (range, box or sphere evaluators), rotation and spin, start frame, drag,
//! gravity and local force, colour/size/alpha curves over particle age, x/y stretch and the flipbook
//! texture. Particles are quads facing the camera, stretched along their travel, or facing a fixed
//! direction. Ribbons join their particles into one strip; mesh emitters, turbulence, clip scale and alpha-level
//! shaping are not interpreted (no effect in the data uses lights or ground collision).

use std::collections::HashMap;
use std::sync::Arc;

use std::io::Cursor;

use anyhow::{Result, anyhow};
use bevy::asset::{RenderAssetUsages, embedded_asset};
use bevy::mesh::{Indices, PrimitiveTopology, VertexAttributeValues};
use bevy::pbr::{ExtendedMaterial, MaterialExtension};
use bevy::prelude::*;
use bevy::render::render_resource::{AsBindGroup, Extent3d, TextureDimension, TextureFormat};
use bevy::shader::ShaderRef;
use binrw::{BinRead, binread};
use serde::Deserialize;

use crate::blueprint::NameIndex;
use crate::ebx::{Ebx, Ref};
use crate::fb::{Archive, Guid, RES_TEXTURE};

use super::animation::{Died, Dying, start_death};
use super::fog::FogOwner;
use super::models::{ModelAssets, ModelLibrary, ModelVisual};
use super::units::{Health, PlayerId, Unit};
use super::{GameData, ViewStep};
use crate::fbassets;
use crate::num::Vec3n;
use crate::pose::Pose;
use crate::team_material::TeamMaterial;
pub use cnc_sim::effects::*;

/// The rotation turning an emitter's forward (Frostbite +Z, Bevy -Z) toward `dir`: the
/// simulation's [`cnc_sim::effects::facing`], for what the view aims itself.
pub fn facing(dir: Vec3) -> Quat {
    let dir = dir.normalize_or(Vec3::NEG_Z);
    let up = if dir.y.abs() > 0.99 { Vec3::Z } else { Vec3::Y };
    Transform::IDENTITY.looking_to(dir, up).rotation
}

/// Particles alive at once per emitter, at most.
pub const MAX_ALIVE: u32 = 64;
/// Self-coloured smoke and dust at the authored colour, in the sun's hue, at this brightness.
const SMOKE_BRIGHTNESS: f32 = 0.85;
/// Seconds a husk stays before sinking away, and how long the sinking takes.
const HUSK_LINGER: f32 = 12.0;
const HUSK_SINK: f32 = 3.0;
/// Debris pieces flung from a wreck, at most.
const MAX_DEBRIS: usize = 16;
const DEBRIS_LIFE: f32 = 7.0;
const GRAVITY: f32 = 9.81;
/// Below this share of health a unit switches to its damaged (`_d2`) model.
const DAMAGED_BELOW: f32 = 0.5;
/// Seconds a repeating emitter without a source keeps going.
const REPEAT_LIMIT: f32 = 12.0;

/// A vehicle or structure was destroyed here.
#[derive(Message)]
struct Wrecked(Vec3);

pub fn plugin(app: &mut App) {
    embedded_asset!(app, "soft_particle.wesl");
    app.add_plugins(MaterialPlugin::<ParticleMaterial>::default());
    app.init_resource::<EffectLibrary>()
        .add_systems(Startup, share_index.after(cnc_sim::effects::build_index))
        .add_message::<Wrecked>()
        .add_systems(Update, (preload, damage_states).in_set(ViewStep::React))
        .add_systems(Update, deaths.after(start_death).in_set(ViewStep::Presentation))
        .add_systems(Update, (death_screenshots.after(deaths), effect_test.before(spawn_effects), effect_stats))
        .add_systems(
            Update,
            (shatter, spawn_effects, run_emitters, update_particles, draw_ribbons, husks, sink_dying_structures, debris)
                .chain()
                .after(deaths)
                .in_set(ViewStep::Presentation),
        )
        .add_systems(Update, power_screenshots.in_set(ViewStep::Presentation));
}

// ---------- emitter data (declarative) ----------

#[derive(Deserialize, Default, Clone, Copy)]
#[serde(default)]
struct V3 {
    x: f32,
    y: f32,
    z: f32,
}

impl V3 {
    fn bevy(self) -> Vec3 {
        crate::space::vec3(Vec3::new(self.x, self.y, self.z))
    }
}

#[derive(Deserialize, Default, Clone, Copy)]
#[serde(default)]
struct V4 {
    x: f32,
    y: f32,
    z: f32,
    w: f32,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct LinearTransform {
    trans: V3,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct EmitterEntity {
    emitter: Option<Ref>,
    #[serde(default)]
    transform: LinearTransform,
    #[serde(default = "QualityBool::on")]
    enable: QualityBool,
    #[serde(default = "QualityFloat::one")]
    spawn_probability: QualityFloat,
}

/// `EffectEntityData`.
#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct EffectEntity {
    max_active_instance_count: QualityInt,
}

/// The game's `QualityScalable*` values: one per effects quality preset
/// (`EffectSystem.EffectQualityLevel`, set with the graphics preset).
#[derive(Deserialize, Clone, Copy)]
#[serde(rename_all = "PascalCase")]
struct QualityScalable<T> {
    low: T,
    medium: T,
    high: T,
    ultra: T,
}

type QualityBool = QualityScalable<bool>;
type QualityFloat = QualityScalable<f32>;
type QualityInt = QualityScalable<i64>;

impl<T: Copy> QualityScalable<T> {
    fn at(&self, quality: crate::quality::Quality) -> T {
        use crate::quality::Quality::*;
        match quality {
            Low => self.low,
            Medium => self.medium,
            High => self.high,
            Ultra => self.ultra,
        }
    }
}

impl QualityBool {
    fn on() -> Self {
        QualityScalable { low: true, medium: true, high: true, ultra: true }
    }
}

impl QualityFloat {
    fn one() -> Self {
        QualityScalable { low: 1.0, medium: 1.0, high: 1.0, ultra: 1.0 }
    }
}

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "PascalCase")]
struct Template {
    lifetime: f32,
    /// Lifetime in frames, for emitters whose `lifetime` is 0 (a one-frame burst, not endless).
    lifetime_frame_count: u32,
    max_count: u32,
    emissive: bool,
    repeat_particle_spawning: bool,
    /// Particles stay attached to what spawned them (tracers riding a projectile).
    follow_spawn_source: bool,
    emittable_type: Emittable,
    emittable_alignment: Alignment,
    world_alignment_direction: V3,
    /// Scales how deep into the scene behind it a particle fades out; -1 is a hard edge.
    soft_particles_fade_distance_multiplier: f32,
}

/// Particle quad material: unlit, faded near the scene behind it (`soft_particle.wesl`).
pub type ParticleMaterial = ExtendedMaterial<StandardMaterial, SoftParticle>;

#[derive(Asset, AsBindGroup, Reflect, Debug, Clone)]
pub struct SoftParticle {
    /// x: 1 / fade distance in metres, 0 for none.
    #[uniform(100)]
    pub fade: Vec4,
}

impl MaterialExtension for SoftParticle {
    fn fragment_shader() -> ShaderRef {
        "embedded://cnc_view/soft_particle.wesl".into()
    }
}

/// Depth over which a particle fades into the scene behind it: half its spawn size, scaled by
/// `1 + SoftParticlesFadeDistanceMultiplier` (the data's multipliers run from -1, a hard edge,
/// to 2; most are 0). The engine's base distance is not in the data.
fn soft_fade_distance(size: f32, multiplier: f32) -> f32 {
    (0.5 * size * (1.0 + multiplier)).max(0.0)
}

#[derive(Deserialize, Default, Clone, Copy, PartialEq, Debug)]
pub enum Emittable {
    #[default]
    #[serde(rename = "EmittableType_Quad")]
    Quad,
    #[serde(rename = "EmittableType_Ribbon")]
    Ribbon,
    #[serde(other)]
    Mesh,
}

/// How a particle quad is oriented.
#[derive(Deserialize, Default, Clone, Copy, PartialEq, Debug)]
pub enum Alignment {
    /// Facing the camera.
    #[default]
    #[serde(rename = "EmittableAlignment_Screen")]
    Screen,
    /// Stretched along the particle's direction of travel, turned toward the camera around it.
    #[serde(rename = "EmittableAlignment_Direction")]
    Direction,
    /// Facing a fixed direction in the emitter's frame (ground rings, shockwaves).
    #[serde(other)]
    Emittable,
}

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "PascalCase")]
struct SpawnRate {
    spawn_rate: f32,
    pre: Option<Ref>,
    /// Smooth spawns within a frame (spawning runs at the rate over the emitter's life either way).
    distribute_over_time: bool,
}

/// A processor scaling one value by an optional evaluator (`Pre`).
#[derive(Deserialize, Default)]
#[serde(default, rename_all = "PascalCase")]
struct Scaled {
    enable: bool,
    pre: Option<Ref>,
    size: f32,
    speed: f32,
    rotation: f32,
    lifetime: f32,
    animation_speed: f32,
    drag_factor: f32,
    gravity: f32,
    local_force: V3,
    random_lifetime_scale: f32,
    rotation_speed: f32,
    /// Value used when there is no evaluator (the stretch processors take `x`: tuned tracer widths
    /// differ there, while `y` holds leftovers).
    default_values: V4,
    color: V3,
    animation_frame: i64,
    /// Where on the quad (-1..1 across each axis) the particle's position sits (`UpdateSizeData`).
    pivot: V4,
}

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "PascalCase")]
struct Evaluator {
    min: f32,
    max: f32,
    coefficients: V4,
    scale_value: f32,
    min_clamp: f32,
    max_clamp: f32,
    color0: V3,
    color1: V3,
    dimensions: V3,
    pivot: V3,
    radius: f32,
    scale: V3,
}

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "PascalCase")]
struct XyzEvaluator {
    min: V3,
    max: V3,
}

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "PascalCase")]
struct TextureCoords {
    base_texture: Option<Ref>,
}

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "PascalCase")]
struct Atlas {
    animation_column_count: u32,
    animation_frame_count: u32,
}

/// `AtlasTextureAsset` pixel data: BC3 with a full mip chain down to 4×4.
#[binread]
#[br(little)]
struct AtlasHeader {
    #[br(temp)]
    _format: u16,
    width: u16,
    height: u16,
    #[br(temp)]
    _pad: u16,
    chunk_id: Guid,
}

/// `x t³ + y t² + z t + w`, scaled and clamped, over normalised particle age.
#[derive(Clone, Copy)]
pub struct Curve {
    c: V4,
    scale: f32,
    min: f32,
    max: f32,
}

impl Curve {
    fn constant(v: f32) -> Curve {
        Curve { c: V4 { w: v, ..V4::default() }, scale: 1.0, min: 0.0, max: 0.0 }
    }

    /// The clamp bounds the curve itself; the scale then applies (curves clamped to 0..1 with
    /// scales of 4 or 7 only make sense this way).
    pub fn at(&self, t: f32) -> f32 {
        let v = ((self.c.x * t + self.c.y) * t + self.c.z) * t + self.c.w;
        let v = if self.max > self.min { v.clamp(self.min, self.max) } else { v };
        v * if self.scale == 0.0 { 1.0 } else { self.scale }
    }
}

/// A random vector from an evaluator: where particles start, or which way they go.
#[derive(Clone, Copy)]
pub enum Distribution {
    Fixed(Vec3),
    /// Per-axis range.
    Range(Vec3, Vec3),
    /// Half-extents and pivot (in half-extents).
    Box(Vec3, Vec3),
    /// Radius, per-axis scale, pivot.
    Sphere(f32, Vec3, Vec3),
}

impl Distribution {
    /// `r` gives three uniform numbers.
    pub fn sample(&self, r: Vec3) -> Vec3 {
        match *self {
            Distribution::Fixed(v) => v,
            Distribution::Range(min, max) => min + (max - min) * r,
            Distribution::Box(half, pivot) => (r - 0.5) * half + pivot * half,
            Distribution::Sphere(radius, scale, pivot) => ((r - 0.5) * 2.0).clamp_length_max(1.0) * radius * scale + pivot,
        }
    }
}

/// Colour/alpha steps over a particle's life; each step is one shared material.
pub const MATERIAL_STEPS: usize = 16;

pub struct EmitterDef {
    /// The emitter document's name, for diagnostics.
    pub name: String,
    /// Chance the emitter starts with its effect (`SpawnProbability`).
    pub probability: f32,
    pub offset: Vec3,
    /// One shared material per life step (colour and alpha baked in), created when the effect loads
    /// so nothing is uploaded on the frame a particle appears.
    pub materials: Vec<Handle<ParticleMaterial>>,
    /// One quad per flipbook frame.
    pub frames: Vec<Handle<Mesh>>,
    pub fps: f32,
    /// Seconds the emitter keeps spawning; 0 is for as long as its source lives.
    pub duration: f32,
    /// Most particles alive at once.
    pub max_count: u32,
    /// Particles per second; without a rate the whole budget spawns at once.
    pub rate: f32,
    pub repeat: bool,
    pub follow: bool,
    pub particle_life: f32,
    pub life_random: f32,
    pub size: f32,
    pub size_random: (f32, f32),
    pub speed: f32,
    pub speed_random: (f32, f32),
    pub direction: Distribution,
    pub drag: f32,
    /// Constant acceleration: gravity plus any local force.
    pub force: Vec3,
    pub position: Distribution,
    /// Flipbook frame particles start on (a range; frames then advance at `fps`).
    pub start_frame: (f32, f32),
    pub rotation: f32,
    /// Turns per second, randomised by the range.
    pub spin: f32,
    pub spin_random: (f32, f32),
    pub size_curve: Option<Curve>,
    pub size_x: Option<Curve>,
    pub size_y: Option<Curve>,
    /// Quad point at the particle's position, -1..1 along X and Y (a beam grows from one end).
    pub pivot: Vec2,
    pub alignment: Alignment,
    /// Facing for [`Alignment::Emittable`], emitter frame.
    pub facing: Vec3,
    /// Emitters each particle carries along (`EmitterData`): a rocket's smoke, a spark's trail.
    pub children: Vec<Arc<EmitterDef>>,
    /// Ribbon emitters draw their particles as one strip, oldest to newest.
    pub ribbon: Option<RibbonStyle>,
}

pub struct RibbonStyle {
    /// White, textured; the strip's vertex colours carry colour and fade.
    pub material: Handle<ParticleMaterial>,
    /// Vertex colour at each life step (as the quad materials' base colours).
    pub colors: Vec<[f32; 4]>,
    /// Particles one repeat of the texture spans.
    pub texture_span: f32,
}

pub struct EffectDef {
    pub emitters: Vec<Arc<EmitterDef>>,
    /// Instances of the effect running at once, at most (`MaxActiveInstanceCount`); a request
    /// beyond them is dropped.
    pub max_instances: Option<u32>,
}

/// Asset stores effects load into.
pub struct EffectAssets<'a> {
    pub meshes: &'a mut Assets<Mesh>,
    pub images: &'a mut Assets<Image>,
    pub materials: &'a mut Assets<ParticleMaterial>,
}

/// Effects by blueprint name, decoded on first use.
#[derive(Resource, Default)]
pub struct EffectLibrary {
    names: Option<NameIndex>,
    effects: HashMap<String, Option<Arc<EffectDef>>>,
    images: HashMap<String, Option<(Handle<Image>, u32, u32)>>,
    quads: HashMap<(u32, u32), Vec<Handle<Mesh>>>,
    /// Debris clusters split into pieces: mesh, centre in model space, section, extent.
    pub debris: HashMap<String, Vec<(Handle<Mesh>, Vec3, usize)>>,
    /// Colour self-lit smoke and dust take on: the sun's hue.
    tint: Option<Vec3>,
}

fn share_index(mut library: ResMut<EffectLibrary>, view: Res<super::ViewData>, names: Res<AssetNames>) {
    // Weapon blueprints reference projectiles and effects anywhere under `_rts/`.
    library.names = names.0.clone();
    let sun = view.lighting.sun_color;
    let hue = Vec3::new(sun.red, sun.green, sun.blue);
    library.tint = Some(hue / hue.max_element().max(1e-3) * SMOKE_BRIGHTNESS);
}

impl EffectLibrary {
    pub fn get(&mut self, archive: &Archive, name: &str, assets: &mut EffectAssets) -> Option<Arc<EffectDef>> {
        if !self.effects.contains_key(name) {
            let effect = self.load(archive, name, assets.meshes, assets.images, assets.materials).map_err(|e| warn!("effect {name}: {e:#}")).ok();
            self.effects.insert(name.to_owned(), effect.map(Arc::new));
        }
        self.effects[name].clone()
    }

    /// Asset names by EBX file GUID (vfx, emitters and blueprints).
    pub fn names(&self) -> Option<&NameIndex> {
        self.names.as_ref()
    }

    fn name_of(&self, r: &Ref) -> Option<String> {
        r.file().and_then(|f| self.names.as_ref()?.get(f)).map(str::to_owned)
    }

    fn load(
        &mut self,
        archive: &Archive,
        name: &str,
        meshes: &mut Assets<Mesh>,
        images: &mut Assets<Image>,
        materials: &mut Assets<ParticleMaterial>,
    ) -> Result<EffectDef> {
        let effect = Ebx::parse(&archive.read_ebx(name)?)?;
        let quality = crate::quality::Quality::from_env();
        let mut emitters = Vec::new();
        for entity in effect.read_all::<EmitterEntity>("EmitterEntityData") {
            let entity = entity?;
            if !entity.enable.at(quality) {
                continue;
            }
            let Some(doc) = entity.emitter.as_ref().and_then(|r| self.name_of(r)) else { continue };
            match self.load_emitter(archive, &doc, entity.transform.trans.bevy(), 0, meshes, images, materials) {
                Ok(mut e) => {
                    e.probability = entity.spawn_probability.at(quality).clamp(0.0, 1.0);
                    emitters.push(Arc::new(e));
                }
                Err(e) => debug!("emitter {doc}: {e:#}"),
            }
        }
        let max_instances =
            effect.read_first::<EffectEntity>("EffectEntityData").and_then(Result::ok).map(|e| e.max_active_instance_count.at(quality).max(0) as u32);
        Ok(EffectDef { emitters, max_instances })
    }

    #[allow(clippy::too_many_arguments)]
    fn load_emitter(
        &mut self,
        archive: &Archive,
        name: &str,
        offset: Vec3,
        depth: u32,
        meshes: &mut Assets<Mesh>,
        images: &mut Assets<Image>,
        materials: &mut Assets<ParticleMaterial>,
    ) -> Result<EmitterDef> {
        let doc = Ebx::parse(&archive.read_ebx(name)?)?;
        let child_docs: Vec<String> = doc
            .instances_of("EmitterData")
            .filter(|i| i.value.field("$").and_then(|b| b.field("Enable")).and_then(|v| v.as_bool()) != Some(false))
            .flat_map(|i| i.value.field("EmitterAssets").map_or(&[][..], |v| v.items()).iter())
            .filter_map(|v| match v {
                crate::ebx::Value::Import(i) => doc.imports.get(*i).and_then(|(file, _)| self.names.as_ref()?.get(file)).map(str::to_owned),
                _ => None,
            })
            .collect();
        let mut children = Vec::new();
        for child in child_docs.iter().filter(|_| depth < 2) {
            match self.load_emitter(archive, child, Vec3::ZERO, depth + 1, meshes, images, materials) {
                Ok(e) => children.push(Arc::new(e)),
                Err(e) => debug!("emitter {child}: {e:#}"),
            }
        }
        let first = |class: &str| -> Option<Scaled> { doc.read_first::<Scaled>(class).and_then(|r| r.ok()) };
        let eval = |r: &Option<Ref>| -> Option<(String, Evaluator)> {
            let r = r.as_ref()?;
            let instance = doc.resolve(r)?;
            Some((instance.type_name.clone(), doc.read_ref::<Evaluator>(r)?.ok()?))
        };
        // A random evaluator scales a value by min..max; anything else counts as ×1.
        let random = |p: &Option<Scaled>| match p.as_ref().and_then(|p| eval(&p.pre)) {
            Some((t, e)) if t.starts_with("Random") => (e.min, e.max),
            _ => (1.0, 1.0),
        };
        let curve = |class: &str| -> Option<Curve> {
            let p = first(class).filter(|p| p.enable)?;
            let (t, e) = eval(&p.pre)?;
            t.starts_with("Polynomial").then_some(Curve { c: e.coefficients, scale: e.scale_value, min: e.min_clamp, max: e.max_clamp })
        };

        let template: Template = doc.read_first("EmitterTemplateData").ok_or_else(|| anyhow!("no EmitterTemplateData"))??;
        if template.emittable_type == Emittable::Mesh {
            return Err(anyhow!("mesh emitters are not supported"));
        }
        // `Enable` is off on every spawn-rate and age processor in the data; they always apply.
        let spawn_rate = doc.read_first::<SpawnRate>("SpawnRateData").and_then(|r| r.ok()).unwrap_or_default();
        let size = first("SpawnSizeData");
        let speed = first("SpawnSpeedData");
        let age = first("UpdateAgeData");
        let animation = first("SpawnAnimationData");
        let rotation = first("SpawnRotationData").filter(|p| p.enable);
        let spin = first("SpawnRotationSpeedData").filter(|p| p.enable);
        // A vector processor's evaluator, else its default value.
        let distribution = |p: &Scaled| -> Distribution {
            let fixed = Distribution::Fixed(V3 { x: p.default_values.x, y: p.default_values.y, z: p.default_values.z }.bevy());
            let Some(r) = p.pre.as_ref() else { return fixed };
            let Some(t) = doc.resolve(r).map(|i| i.type_name.clone()) else { return fixed };
            if t.starts_with("RandomXYZ") {
                let Some(Ok(e)) = doc.read_ref::<XyzEvaluator>(r) else { return fixed };
                return Distribution::Range(e.min.bevy().min(e.max.bevy()), e.min.bevy().max(e.max.bevy()));
            }
            let Some(Ok(e)) = doc.read_ref::<Evaluator>(r) else { return fixed };
            if t.starts_with("Box") {
                Distribution::Box(e.dimensions.bevy().abs(), e.pivot.bevy())
            } else if t.contains("Sphere") {
                // Scale is per axis, so not converted like a position.
                Distribution::Sphere(e.radius, Vec3::new(e.scale.x, e.scale.y, e.scale.z), e.pivot.bevy())
            } else {
                fixed
            }
        };
        let position = first("SpawnPositionData").filter(|p| p.enable).map_or(Distribution::Fixed(Vec3::ZERO), |p| distribution(&p));
        // Without a direction processor particles go every which way.
        let direction =
            first("SpawnDirectionData").filter(|p| p.enable).map_or(Distribution::Range(Vec3::splat(-1.0), Vec3::ONE), |p| distribution(&p));
        let start_frame = first("SpawnAnimationFrameData").filter(|p| p.enable).map_or((0.0, 0.0), |p| match eval(&p.pre) {
            Some((t, e)) if t.starts_with("Random") => (e.min, e.max),
            _ => (p.animation_frame as f32, p.animation_frame as f32),
        });
        let color = first("UpdateColorData").filter(|p| p.enable).map(|p| match eval(&p.pre) {
            Some((t, e)) if t.starts_with("PolynomialColor") => (
                Vec3::new(e.color0.x, e.color0.y, e.color0.z),
                Vec3::new(e.color1.x, e.color1.y, e.color1.z),
                Curve { c: e.coefficients, scale: 1.0, min: 0.0, max: 1.0 },
            ),
            _ => {
                let c = Vec3::new(p.color.x, p.color.y, p.color.z);
                (c, c, Curve::constant(0.0))
            }
        });
        let alpha_curve = curve("UpdateTransparencyData");
        // Stretch along one axis: an evaluator over age, else the processor's default value.
        let axis = |class: &str, pick: fn(V4) -> f32| -> Option<Curve> {
            let p = first(class).filter(|p| p.enable)?;
            match eval(&p.pre) {
                Some((t, e)) if t.starts_with("Polynomial") => {
                    Some(Curve { c: e.coefficients, scale: e.scale_value, min: e.min_clamp, max: e.max_clamp })
                }
                _ => Some(Curve::constant(pick(p.default_values))),
            }
        };
        let texture = doc
            .read_first::<TextureCoords>("UpdateTextureCoordsData")
            .and_then(|r| r.ok())
            .and_then(|t| t.base_texture)
            .and_then(|r| self.name_of(&r));
        let (image, columns, frame_count) = match &texture {
            Some(t) => self.image(archive, t, images).map_or((None, 1, 1), |(h, c, f)| (Some(h), c, f)),
            None => (None, 1, 1),
        };
        let frames = self.quads(columns, frame_count, meshes);
        let emissive = template.emissive;
        let tint = self.tint.unwrap_or(Vec3::splat(SMOKE_BRIGHTNESS));
        // Particles are self-coloured: the scene's sky light turned the authored greys and browns
        // blue. Fire adds, everything else blends.
        let colors: Vec<LinearRgba> = (0..MATERIAL_STEPS)
            .map(|i| {
                let t = (i as f32 + 0.5) / MATERIAL_STEPS as f32;
                let alpha = alpha_curve.map_or(1.0 - t, |c| c.at(t)).clamp(0.0, 1.0);
                let rgb = color.map_or(Vec3::ONE, |(c0, c1, curve)| c1 + (c0 - c1) * curve.at(t));
                if emissive {
                    LinearRgba::new(rgb.x * alpha, rgb.y * alpha, rgb.z * alpha, alpha)
                } else {
                    let rgb = rgb.min(Vec3::ONE) * tint;
                    LinearRgba::new(rgb.x, rgb.y, rgb.z, alpha)
                }
            })
            .collect();
        // The size a particle is born at, on average: the processor's value times its random
        // scale and the size curve's start. Driving dust (`SpawnSize` 5, ×0.3..1.2, curve from
        // 0.48) is born about 1.8 m across, not 5 m; fading over the larger size hid it entirely
        // a few tens of centimetres over the ground.
        let spawn_size = {
            let (lo, hi) = random(&size);
            size.as_ref().map_or(1.0, |s| s.size) * (lo + hi) * 0.5 * curve("UpdateSizeData").map_or(1.0, |c| c.at(0.0))
        };
        let fade = soft_fade_distance(spawn_size, template.soft_particles_fade_distance_multiplier);
        let soft = SoftParticle { fade: Vec4::new(if fade > 0.0 { 1.0 / fade } else { 0.0 }, 0.0, 0.0, 0.0) };
        let mut material = |base_color: LinearRgba| {
            materials.add(ParticleMaterial {
                base: StandardMaterial {
                    base_color_texture: image.clone(),
                    base_color: Color::LinearRgba(base_color),
                    unlit: true,
                    fog_enabled: true,
                    alpha_mode: if emissive { AlphaMode::Add } else { AlphaMode::Blend },
                    double_sided: true,
                    cull_mode: None,
                    ..default()
                },
                extension: soft.clone(),
            })
        };
        let ribbon = (template.emittable_type == Emittable::Ribbon).then(|| RibbonStyle {
            material: material(LinearRgba::WHITE),
            colors: colors.iter().map(|c| c.to_f32_array()).collect(),
            texture_span: doc
                .instances_of("UpdateRibbonTextureData")
                .find_map(|i| i.value.field("TextureParticleCount").and_then(crate::ebx::Value::as_i64))
                .map_or(1.0, |n| n.max(1) as f32),
        });
        let materials = colors.into_iter().map(material).collect();
        let duration = if template.lifetime <= 0.0 && template.lifetime_frame_count > 0 {
            template.lifetime_frame_count as f32 / 30.0
        } else {
            template.lifetime.max(0.0)
        };
        // Like every scaled processor, the rate is its value times its evaluator: driving dust is
        // `SpawnRate` 1 times a random 10..15 a second.
        let rate = {
            let (lo, hi) = match eval(&spawn_rate.pre) {
                Some((t, e)) if t.starts_with("Random") => (e.min, e.max),
                _ => (1.0, 1.0),
            };
            (spawn_rate.spawn_rate * (lo + hi) * 0.5).max(0.0)
        };
        trace!(
            "emitter {name}: tex {texture:?} {columns}x{frame_count} life {} max {} rate {} distribute {} plife {:?} align {:?} follow {}",
            template.lifetime,
            template.max_count,
            rate,
            spawn_rate.distribute_over_time,
            age.as_ref().map(|a| a.lifetime),
            template.emittable_alignment,
            template.follow_spawn_source
        );
        Ok(EmitterDef {
            name: name.to_owned(),
            probability: 1.0,
            offset,
            materials,
            frames,
            fps: animation.as_ref().map_or(0.0, |a| a.animation_speed),
            duration,
            max_count: template.max_count.clamp(1, MAX_ALIVE),
            rate,
            repeat: template.repeat_particle_spawning,
            follow: template.follow_spawn_source,
            particle_life: age.as_ref().map_or(1.0, |a| a.lifetime).max(0.02),
            life_random: age.as_ref().map_or(0.0, |a| a.random_lifetime_scale).clamp(0.0, 1.0),
            size: size.as_ref().map_or(1.0, |s| s.size),
            size_random: random(&size),
            speed: speed.as_ref().filter(|s| s.enable).map_or(0.0, |s| s.speed),
            speed_random: random(&speed),
            direction,
            drag: first("AirResistanceData").filter(|a| a.enable).map_or(0.0, |a| a.drag_factor),
            force: first("GravityData").filter(|g| g.enable).map_or(Vec3::ZERO, |g| Vec3::NEG_Y * 9.81 * g.gravity)
                + first("LocalForceData").filter(|f| f.enable).map_or(Vec3::ZERO, |f| f.local_force.bevy()),
            position,
            start_frame,
            rotation: rotation.as_ref().map_or(0.0, |r| r.rotation),
            spin: spin.as_ref().map_or(0.0, |s| s.rotation_speed),
            spin_random: random(&spin),
            size_curve: curve("UpdateSizeData"),
            pivot: first("UpdateSizeData").filter(|p| p.enable).map_or(Vec2::ZERO, |p| Vec2::new(p.pivot.x, p.pivot.y)),
            size_x: axis("UpdateSizeXData", |v| v.x),
            size_y: axis("UpdateSizeYData", |v| v.x),
            alignment: template.emittable_alignment,
            facing: template.world_alignment_direction.bevy().normalize_or(Vec3::Y),
            children,
            ribbon,
        })
    }

    /// An atlas (flipbook) or plain texture, with its column and frame counts.
    fn image(&mut self, archive: &Archive, name: &str, images: &mut Assets<Image>) -> Option<(Handle<Image>, u32, u32)> {
        if !self.images.contains_key(name) {
            let loaded = load_effect_texture(archive, name).map_err(|e| warn!("effect texture {name}: {e:#}")).ok();
            self.images.insert(name.to_owned(), loaded.map(|(img, c, f)| (images.add(img), c, f)));
        }
        self.images[name].clone()
    }

    fn quads(&mut self, columns: u32, frames: u32, meshes: &mut Assets<Mesh>) -> Vec<Handle<Mesh>> {
        self.quads
            .entry((columns, frames))
            .or_insert_with(|| {
                let rows = frames.div_ceil(columns.max(1)).max(1);
                (0..frames.max(1))
                    .map(|f| {
                        let (u0, v0) = ((f % columns) as f32 / columns as f32, (f / columns) as f32 / rows as f32);
                        let (u1, v1) = (u0 + 1.0 / columns as f32, v0 + 1.0 / rows as f32);
                        meshes.add(quad([u0, v0, u1, v1]))
                    })
                    .collect()
            })
            .clone()
    }
}

/// A unit quad in XY facing +Z, with the given UV rectangle.
fn quad(uv: [f32; 4]) -> Mesh {
    let [u0, v0, u1, v1] = uv;
    Mesh::new(PrimitiveTopology::TriangleList, RenderAssetUsages::RENDER_WORLD)
        .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, vec![[-0.5, -0.5, 0.0], [0.5, -0.5, 0.0], [0.5, 0.5, 0.0], [-0.5, 0.5, 0.0]])
        .with_inserted_attribute(Mesh::ATTRIBUTE_NORMAL, vec![[0.0, 0.0, 1.0]; 4])
        .with_inserted_attribute(Mesh::ATTRIBUTE_UV_0, vec![[u0, v1], [u1, v1], [u1, v0], [u0, v0]])
        .with_inserted_indices(Indices::U16(vec![0, 1, 2, 0, 2, 3]))
}

fn load_effect_texture(archive: &Archive, name: &str) -> Result<(Image, u32, u32)> {
    let entry = archive.res.get(name).ok_or_else(|| anyhow!("{name} not found"))?;
    if entry.res_type == RES_TEXTURE {
        return Ok((fbassets::load_texture(archive, name, true)?, 1, 1));
    }
    let (_, d) = archive.read_res(name)?;
    let header = AtlasHeader::read(&mut Cursor::new(&d))?;
    let (width, height) = (header.width as u32, header.height as u32);
    // BC3 levels down to 4×4.
    let mut sizes = Vec::new();
    let (mut w, mut h) = (width, height);
    loop {
        sizes.push((w.max(4) * h.max(4)) as usize);
        if w <= 4 && h <= 4 {
            break;
        }
        (w, h) = ((w / 2).max(1), (h / 2).max(1));
    }
    let mut data = archive.read_chunk(&header.chunk_id)?;
    let mut levels = 0;
    let mut total = 0;
    for s in &sizes {
        if total + s > data.len() {
            break;
        }
        total += s;
        levels += 1;
    }
    data.truncate(total);
    let mut image = Image::new(
        Extent3d { width, height, depth_or_array_layers: 1 },
        TextureDimension::D2,
        data,
        TextureFormat::Bc3RgbaUnormSrgb,
        RenderAssetUsages::RENDER_WORLD,
    );
    image.texture_descriptor.mip_level_count = levels.max(1);
    let atlas = Ebx::parse(&archive.read_ebx(name)?)?;
    let grid: Atlas = atlas.read_first("AtlasTextureAsset").transpose()?.unwrap_or_default();
    Ok((image, grid.animation_column_count.max(1), grid.animation_frame_count.max(1)))
}

// ---------- runtime ----------

/// Where an effect source is this frame. Top-level entities (units, projectiles) use their
/// `Transform`, already moved this frame; children (bones, attachment anchors) their
/// `GlobalTransform`, which lags a frame but carries the parents.
type SourceQuery<'w, 's, F> = Query<'w, 's, (&'static Transform, &'static GlobalTransform, Has<ChildOf>), F>;

fn source_pose<F: bevy::ecs::query::QueryFilter>(sources: &SourceQuery<F>, e: Entity) -> Option<(Vec3, Quat)> {
    let (tf, global, child) = sources.get(e).ok()?;
    if child {
        let (_, rotation, translation) = global.to_scale_rotation_translation();
        // A bone scaled to nothing (a harvester's hidden crate) has no rotation to give.
        Some((translation, if rotation.is_finite() { rotation } else { Quat::IDENTITY }))
    } else {
        Some((tf.translation, tf.rotation))
    }
}

#[derive(Component)]
pub struct EmitterState {
    def: Arc<EmitterDef>,
    scale: f32,
    age: f32,
    spawned: u32,
    carry: f32,
    seed: u32,
    /// Entity the emitter rides on, and its offset in that entity's frame.
    follow: Option<Entity>,
    offset: Vec3,
    /// Ages at which the particles alive now expire.
    alive: Vec<f32>,
    /// Seconds a repeating emitter without a source keeps going.
    budget: f32,
    owner: Option<PlayerId>,
    /// The strip a ribbon emitter's particles make.
    ribbon: Option<Entity>,
    /// The effect instance the emitter belongs to: its effect and the request's number.
    instance: (Arc<EffectDef>, u64),
}

/// One ribbon emitter's strip: a mesh rebuilt each frame through its particles and its emitter.
#[derive(Component)]
struct Ribbon {
    def: Arc<EmitterDef>,
    emitter: Entity,
    mesh: Handle<Mesh>,
}

/// Spawns an emitter (and its ribbon strip, for ribbon emitters).
#[allow(clippy::too_many_arguments)]
fn spawn_emitter(
    commands: &mut Commands,
    meshes: &mut Assets<Mesh>,
    def: &Arc<EmitterDef>,
    transform: Transform,
    scale: f32,
    seed: u32,
    follow: Option<Entity>,
    offset: Vec3,
    owner: Option<PlayerId>,
    instance: (Arc<EffectDef>, u64),
) {
    let emitter = commands.spawn_empty().id();
    let ribbon = def.ribbon.as_ref().map(|style| {
        let mesh = meshes.add(Mesh::new(PrimitiveTopology::TriangleList, RenderAssetUsages::default()));
        let mut strip = commands.spawn((
            Mesh3d(mesh.clone()),
            MeshMaterial3d(style.material.clone()),
            Transform::IDENTITY,
            Visibility::default(),
            bevy::light::NotShadowCaster,
            bevy::light::NotShadowReceiver,
            // The strip moves through the world; its bounds are never computed again.
            bevy::camera::visibility::NoFrustumCulling,
            Ribbon { def: def.clone(), emitter, mesh },
        ));
        if let Some(team) = owner {
            strip.insert(FogOwner(team));
        }
        strip.id()
    });
    commands.entity(emitter).insert((
        transform,
        EmitterState {
            def: def.clone(),
            scale,
            age: 0.0,
            spawned: 0,
            carry: 0.0,
            seed,
            follow,
            offset,
            alive: Vec::new(),
            budget: REPEAT_LIMIT,
            owner,
            ribbon,
            instance,
        },
    ));
}

/// Whether an emitter whose spawning has run its course starts over. Endless (`Lifetime` 0) and
/// repeating emitters go on while their source lives, or for [`REPEAT_LIMIT`] without one; a timed
/// burst that doesn't repeat plays once, wherever it rides: a structure's 0.1 s deploy puff, a
/// tracer's 2 s of trail.
fn runs_again(rate: f32, duration: f32, repeat: bool, has_source: bool, budget: f32) -> bool {
    rate > 0.0 && (repeat || duration <= 0.0) && (has_source || budget > 0.0)
}

#[derive(Component)]
struct Particle {
    def: Arc<EmitterDef>,
    age: f32,
    life: f32,
    velocity: Vec3,
    /// Direction of travel at spawn, in the frame below.
    dir_local: Vec3,
    /// The emitter's (or its source's) rotation.
    frame_rot: Quat,
    size: f32,
    rotation: f32,
    /// Radians per second.
    spin: f32,
    frame: usize,
    first_frame: usize,
    step: usize,
    /// Source the particle rides on, and its offset from it (world axes).
    anchor: Option<Entity>,
    local: Vec3,
    /// How far the quad sits off the particle's position, for its pivot.
    shift: Vec3,
    /// The strip this particle is a point of (its own quad stays hidden).
    ribbon: Option<Entity>,
}

/// Cheap deterministic noise for spawn variation.
fn hash(seed: u32) -> f32 {
    let mut h = seed.wrapping_mul(0x9E37_79B9) ^ 0x85EB_CA6B;
    h = (h ^ (h >> 15)).wrapping_mul(0x2C1B_3C6D);
    (h ^ (h >> 12)) as f32 / u32::MAX as f32
}

#[allow(clippy::too_many_arguments)]
pub fn spawn_effects(
    mut commands: Commands,
    mut requests: MessageReader<SpawnEffect>,
    mut library: ResMut<EffectLibrary>,
    data: Res<GameData>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut images: ResMut<Assets<Image>>,
    mut materials: ResMut<Assets<ParticleMaterial>>,
    time: Res<Time>,
    running: Query<&EmitterState>,
    mut next_instance: Local<u64>,
) {
    let mut assets = EffectAssets { meshes: &mut meshes, images: &mut images, materials: &mut materials };
    // Instances running now, by effect.
    let mut active: HashMap<*const EffectDef, std::collections::HashSet<u64>> = HashMap::new();
    for state in &running {
        active.entry(Arc::as_ptr(&state.instance.0)).or_default().insert(state.instance.1);
    }
    for (n, req) in requests.read().enumerate() {
        let Some(effect) = library.get(&data.archive, &req.name, &mut assets) else { continue };
        let instances = active.entry(Arc::as_ptr(&effect)).or_default();
        if !admits(effect.max_instances, instances.len()) {
            trace!("{}: {} instances already", req.name, instances.len());
            continue;
        }
        *next_instance += 1;
        instances.insert(*next_instance);
        let seed = (time.elapsed_secs() * 1000.0) as u32 ^ (n as u32 * 7919);
        for (i, def) in effect.emitters.iter().enumerate() {
            let seed = seed.wrapping_add(i as u32 * 104_729);
            if def.probability < 1.0 && hash(seed ^ 0x5EED) >= def.probability {
                continue;
            }
            let (scale, rotation) = (req.scale.to_f32(), req.pose.rotation());
            let offset = def.offset * scale;
            let transform = Transform::from_translation(req.pose.pos.to_vec3() + rotation * offset).with_rotation(rotation);
            spawn_emitter(&mut commands, assets.meshes, def, transform, scale, seed, req.follow, offset, req.owner, (effect.clone(), *next_instance));
        }
    }
}

/// Whether an effect with `running` instances may start another, under its cap.
fn admits(max_instances: Option<u32>, running: usize) -> bool {
    max_instances.is_none_or(|max| running < max as usize)
}

fn run_emitters(
    mut commands: Commands,
    time: Res<Time>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut emitters: Query<(Entity, &mut Transform, &mut EmitterState)>,
    sources: SourceQuery<Without<EmitterState>>,
) {
    let dt = time.delta_secs();
    for (e, mut tf, mut state) in &mut emitters {
        let def = state.def.clone();
        if let Some(source) = state.follow {
            let Some((at, rotation)) = source_pose(&sources, source) else {
                commands.entity(e).despawn();
                continue;
            };
            tf.translation = at + rotation * state.offset;
            tf.rotation = rotation;
        }
        // Spawning runs over the emitter's life (the part of this frame inside it); the first
        // particle comes at once so even the briefest flash shows.
        let active = if def.duration > 0.0 { (def.duration - state.age).clamp(0.0, dt) } else { dt };
        let fresh = state.age == 0.0 && state.spawned == 0;
        state.age += dt;
        let age = state.age;
        state.alive.retain(|&expiry| expiry > age);
        let room = def.max_count.saturating_sub(state.alive.len() as u32);
        let due = if def.rate > 0.0 {
            state.carry += def.rate * active + if fresh { 1.0 } else { 0.0 };
            let n = state.carry.floor() as u32;
            state.carry -= n as f32;
            n
        } else if fresh {
            def.max_count
        } else {
            0
        };
        for _ in 0..due.min(room) {
            state.spawned += 1;
            let k = state.seed.wrapping_add(state.spawned * 31);
            let r = |i: u32| hash(k.wrapping_add(i));
            let lerp = |(a, b): (f32, f32), t: f32| a + (b - a) * t;
            let dir_local = def.direction.sample(Vec3::new(r(1), r(2), r(3))).normalize_or(Vec3::Y);
            let local = def.position.sample(Vec3::new(r(4), r(5), r(6)));
            let first_frame = lerp(def.start_frame, r(13)).max(0.0) as usize % def.frames.len();
            let size = def.size * lerp(def.size_random, r(7)) * state.scale;
            let speed = def.speed * lerp(def.speed_random, r(8)) * state.scale;
            let life = def.particle_life * (1.0 - def.life_random * r(10));
            let spin = def.spin * lerp(def.spin_random, r(11)) * std::f32::consts::TAU * if r(12) < 0.5 { -1.0 } else { 1.0 };
            let offset = tf.rotation * (local * state.scale);
            let anchor = state.follow.filter(|_| def.follow);
            state.alive.push(age + life);
            let mut particle = commands.spawn((
                Mesh3d(def.frames[first_frame].clone()),
                MeshMaterial3d(def.materials[0].clone()),
                Transform::from_translation(tf.translation + offset).with_scale(Vec3::splat(size.max(0.01))),
                Particle {
                    def: def.clone(),
                    age: 0.0,
                    life,
                    velocity: tf.rotation * dir_local * speed,
                    dir_local,
                    frame_rot: tf.rotation,
                    size,
                    rotation: def.rotation * (r(9) - 0.5) * std::f32::consts::TAU,
                    spin,
                    frame: first_frame,
                    first_frame,
                    step: 0,
                    anchor,
                    local: offset
                        + if anchor.is_some() {
                            tf.translation - source_pose(&sources, state.follow.unwrap()).map_or(tf.translation, |(at, _)| at)
                        } else {
                            Vec3::ZERO
                        },
                    shift: Vec3::ZERO,
                    ribbon: state.ribbon,
                },
                bevy::light::NotShadowCaster,
                bevy::light::NotShadowReceiver,
            ));
            if let Some(team) = state.owner {
                particle.insert(FogOwner(team));
            }
            if state.ribbon.is_some() {
                particle.insert(Visibility::Hidden);
            }
            let particle = particle.id();
            for child in &def.children {
                let transform = Transform::from_translation(tf.translation + offset).with_rotation(tf.rotation);
                spawn_emitter(
                    &mut commands,
                    &mut meshes,
                    child,
                    transform,
                    state.scale,
                    k.wrapping_mul(7),
                    Some(particle),
                    Vec3::ZERO,
                    state.owner,
                    state.instance.clone(),
                );
            }
        }
        let finished = if def.rate > 0.0 { def.duration <= 0.0 || state.age >= def.duration } else { state.spawned > 0 };
        if finished {
            if runs_again(def.rate, def.duration, def.repeat, state.follow.is_some(), state.budget) {
                state.budget -= state.age;
                state.age = 0.0;
                state.alive.iter_mut().for_each(|x| *x -= age);
            } else {
                commands.entity(e).despawn();
            }
        }
    }
}

fn update_particles(
    mut commands: Commands,
    time: Res<Time>,
    camera: Single<&GlobalTransform, With<Camera3d>>,
    mut particles: Query<(Entity, &mut Transform, &mut Particle, &mut Mesh3d, &mut MeshMaterial3d<ParticleMaterial>)>,
    sources: SourceQuery<Without<Particle>>,
) {
    let dt = time.delta_secs();
    let view = camera.compute_transform();
    for (e, mut tf, mut p, mut mesh, mut material) in &mut particles {
        p.age += dt;
        let def = p.def.clone();
        let t = p.age / p.life;
        if t >= 1.0 {
            commands.entity(e).despawn();
            continue;
        }
        tf.translation -= p.shift;
        p.velocity = (p.velocity + def.force * dt) * (-def.drag * dt).exp();
        p.rotation += p.spin * dt;
        let step = p.velocity * dt;
        match p.anchor.map(|a| source_pose(&sources, a)) {
            Some(Some((at, rotation))) => {
                p.local += step;
                p.frame_rot = rotation;
                tf.translation = at + p.local;
            }
            Some(None) => {
                // The source is gone: carry on from where it was.
                p.anchor = None;
                tf.translation += step;
            }
            None => tf.translation += step,
        }
        let size = p.size * def.size_curve.map_or(1.0, |c| c.at(t));
        let (sx, sy) = (def.size_x.map_or(1.0, |c| c.at(t)), def.size_y.map_or(1.0, |c| c.at(t)));
        tf.scale = Vec3::new((size * sx).max(0.01), (size * sy).max(0.01), 1.0);
        tf.rotation = match def.alignment {
            Alignment::Screen => view.rotation * Quat::from_rotation_z(p.rotation),
            Alignment::Direction => {
                let dir = if p.anchor.is_none() && p.velocity.length_squared() > 0.01 { p.velocity.normalize() } else { p.frame_rot * p.dir_local };
                // The quad's X (its texture's U, and `UpdateSizeX`) runs along the travel: streaks,
                // sparks and tracers stretch only in X.
                let to_camera = (view.translation - tf.translation).normalize_or(Vec3::Y);
                let y = to_camera.cross(dir).normalize_or(Vec3::Y);
                Quat::from_mat3(&Mat3::from_cols(dir, y, dir.cross(y)))
            }
            Alignment::Emittable => Quat::from_rotation_arc(Vec3::Z, p.frame_rot * def.facing) * Quat::from_rotation_z(p.rotation),
        };
        p.shift = tf.rotation * (def.pivot.extend(0.0) * tf.scale * 0.5);
        tf.translation += p.shift;
        // Flipbooks play at their rate from a (possibly random) start frame, else once over the life.
        let frame = if def.fps > 0.0 {
            (p.first_frame + (p.age * def.fps) as usize).min(def.frames.len() - 1)
        } else if def.start_frame.1 > 0.0 {
            p.first_frame
        } else {
            ((t * def.frames.len() as f32) as usize).min(def.frames.len() - 1)
        };
        if frame != p.frame {
            p.frame = frame;
            mesh.0 = def.frames[frame].clone();
        }
        let step = ((t * MATERIAL_STEPS as f32) as usize).min(MATERIAL_STEPS - 1);
        if step != p.step {
            p.step = step;
            material.0 = def.materials[step].clone();
        }
    }
}

/// Rebuilds each ribbon's strip through its particles, oldest first, ending at its emitter while
/// that lives; a strip goes once its emitter and particles are gone.
fn draw_ribbons(
    mut commands: Commands,
    camera: Single<&GlobalTransform, With<Camera3d>>,
    ribbons: Query<(Entity, &Ribbon)>,
    particles: Query<(&Transform, &Particle)>,
    emitters: Query<&Transform, With<EmitterState>>,
    mut meshes: ResMut<Assets<Mesh>>,
) {
    if ribbons.is_empty() {
        return;
    }
    let eye = camera.translation();
    // (age, position, width, life fraction) per strip.
    let mut points: HashMap<Entity, Vec<(f32, Vec3, f32, f32)>> = HashMap::new();
    for (tf, p) in &particles {
        if let Some(ribbon) = p.ribbon {
            points.entry(ribbon).or_default().push((p.age, tf.translation, tf.scale.x, p.age / p.life));
        }
    }
    for (e, ribbon) in &ribbons {
        let mut strip = points.remove(&e).unwrap_or_default();
        let head = emitters.get(ribbon.emitter).ok();
        if strip.is_empty() && head.is_none() {
            commands.entity(e).despawn();
            continue;
        }
        strip.sort_by(|a, b| b.0.total_cmp(&a.0));
        if let (Some(head), Some(&(_, _, width, _))) = (head, strip.last()) {
            strip.push((0.0, head.translation, width, 0.0));
        }
        let Some(mut mesh) = meshes.get_mut(&ribbon.mesh) else { continue };
        let Some(style) = ribbon.def.ribbon.as_ref() else { continue };
        let (mut positions, mut uvs, mut colors, mut indices) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
        for (i, &(_, at, width, t)) in strip.iter().enumerate() {
            let before = strip[i.saturating_sub(1)].1;
            let after = strip[(i + 1).min(strip.len() - 1)].1;
            let along = (after - before).normalize_or(Vec3::X);
            let side = along.cross(eye - at).normalize_or(Vec3::Y) * width * 0.5;
            let u = i as f32 / style.texture_span;
            let step = ((t * MATERIAL_STEPS as f32) as usize).min(MATERIAL_STEPS - 1);
            positions.extend([at - side, at + side]);
            uvs.extend([[u, 1.0], [u, 0.0]]);
            colors.extend([style.colors[step]; 2]);
            if i > 0 {
                let k = (i as u32 - 1) * 2;
                indices.extend([k, k + 1, k + 3, k, k + 3, k + 2]);
            }
        }
        if strip.len() < 2 {
            positions.clear();
            uvs.clear();
            colors.clear();
        }
        mesh.insert_attribute(Mesh::ATTRIBUTE_POSITION, positions);
        mesh.insert_attribute(Mesh::ATTRIBUTE_UV_0, uvs);
        mesh.insert_attribute(Mesh::ATTRIBUTE_COLOR, colors);
        mesh.insert_indices(Indices::U32(indices));
    }
}

// ---------- damage states, deaths, husks and debris ----------

/// A unit already showing its damaged model.
#[derive(Component)]
struct Damaged;

/// What's left of a destroyed vehicle or structure.
#[derive(Component)]
struct Husk {
    age: f32,
    sink: f32,
    /// Seconds before it sinks away: the blueprint's `DecayTime`, else [`HUSK_LINGER`].
    linger: f32,
}

#[derive(Component)]
struct DebrisPiece {
    velocity: Vec3,
    spin: Vec3,
    age: f32,
    resting: bool,
}

/// The first of `names` whose mesh ships with the game.
fn first_mesh(data: &GameData, names: impl IntoIterator<Item = String>) -> Option<String> {
    names.into_iter().find(|n| data.archive.res.contains_key(&format!("{n}_mesh")))
}

/// Husk, damaged-model and debris variants of an art path that ship with the game.
fn wreck_variants(data: &GameData, art: &str) -> Vec<String> {
    let suffixes =
        ["d2", "huska", "huskb", "huskc", "d2debriscluster", "huskadebriscluster", "huskbdebriscluster", "huskcdebriscluster", "husk_debriscluster"];
    suffixes.iter().filter_map(|s| first_mesh(data, [format!("{art}_{s}")])).collect()
}

/// Loads each new unit type's wreck models and death effect up front: textures uploaded on the
/// frame of death would show untextured, and decoding them there stalls the battle.
#[allow(clippy::too_many_arguments)]
fn preload(
    data: Res<GameData>,
    library: Option<ResMut<ModelLibrary>>,
    mut effects: ResMut<EffectLibrary>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut team_mats: ResMut<Assets<TeamMaterial>>,
    mut images: ResMut<Assets<Image>>,
    mut particle_mats: ResMut<Assets<ParticleMaterial>>,
    units: Query<&Unit, Added<Unit>>,
    mut seen: Local<std::collections::HashSet<String>>,
) {
    let Some(mut library) = library else { return };
    for unit in &units {
        if !seen.insert(unit.def.clone()) {
            continue;
        }
        let Some(def) = data.catalog.unit(&unit.def) else { continue };
        if matches!(def.kind, crate::blueprint::UnitKind::Infantry | crate::blueprint::UnitKind::Squad) {
            continue;
        }
        let Some(art) = def.art_path.as_deref() else { continue };
        let mut assets = ModelAssets { meshes: &mut meshes, materials: &mut team_mats, images: &mut images };
        for variant in wreck_variants(&data, art) {
            library.get_variant(&data.archive, &data.materials, art, &variant, &mut assets);
        }
        for death in &def.death_effects {
            effects.get(&data.archive, &death.effect, &mut EffectAssets { meshes: &mut meshes, images: &mut images, materials: &mut particle_mats });
        }
    }
}

/// Below half health, vehicles and structures switch to their `_d2` damaged model.
#[allow(clippy::too_many_arguments, clippy::type_complexity)]
fn damage_states(
    mut commands: Commands,
    data: Res<GameData>,
    library: Option<ResMut<ModelLibrary>>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut team_mats: ResMut<Assets<TeamMaterial>>,
    mut images: ResMut<Assets<Image>>,
    mut bindposes: ResMut<Assets<bevy::mesh::skinning::SkinnedMeshInverseBindposes>>,
    units: Query<(Entity, &Unit, &Health, &PlayerId, &Children), (Without<Damaged>, Without<super::construction::UnderConstruction>)>,
    visuals: Query<(), With<ModelVisual>>,
) {
    let Some(mut library) = library else { return };
    for (e, unit, health, &team, children) in &units {
        if health.hp.to_f32() > health.max.to_f32() * DAMAGED_BELOW {
            continue;
        }
        commands.entity(e).insert(Damaged);
        let Some(art) = data.catalog.unit(&unit.def).and_then(|d| d.art_path.clone()) else { continue };
        let Some(d2) = first_mesh(&data, [format!("{art}_d2")]) else { continue };
        let mut assets = ModelAssets { meshes: &mut meshes, materials: &mut team_mats, images: &mut images };
        let rigged = library.peek(&art).is_some_and(|m| m.skeleton().is_some());
        let Some(model) = library.get_variant(&data.archive, &data.materials, &art, &d2, &mut assets) else { continue };
        // A rigid damaged mesh would freeze turrets and doors; only swap where it can follow the rig.
        if rigged && !model.is_skinned() {
            continue;
        }
        for child in children.iter().filter(|c| visuals.contains(*c)) {
            commands.entity(child).despawn();
        }
        super::models::spawn_model(&mut commands, e, model, team, &mut bindposes);
    }
}

/// Destroyed units: detonation effect; vehicles and structures leave a husk and throw debris.
/// A husk replaces the unit's model at once; a structure without one collapses into the ground
/// while the simulation keeps it.
#[allow(clippy::too_many_arguments)]
fn deaths(
    mut commands: Commands,
    data: Res<GameData>,
    library: Option<ResMut<ModelLibrary>>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut team_mats: ResMut<Assets<TeamMaterial>>,
    mut images: ResMut<Assets<Image>>,
    mut bindposes: ResMut<Assets<bevy::mesh::skinning::SkinnedMeshInverseBindposes>>,
    mut effects: MessageWriter<SpawnEffect>,
    mut wrecked: MessageWriter<Wrecked>,
    mut effect_library: ResMut<EffectLibrary>,
    time: Res<Time>,
    frame: Res<bevy::diagnostic::FrameCount>,
    mut died: MessageReader<Died>,
    children: Query<&Children>,
    // A site's ghost or build rig goes too.
    visuals: Query<(), Or<(With<ModelVisual>, With<super::sites::BuildRig>, With<super::sites::SiteGhost>)>>,
) {
    let Some(mut library) = library else { return };
    for (n, d) in died.read().enumerate() {
        let Some(def) = data.catalog.unit(&d.def) else { continue };
        let Some(art) = def.art_path.clone() else { continue };
        let tf = &d.pose.to_transform(Vec3::ONE);
        let infantry = matches!(def.kind, crate::blueprint::UnitKind::Infantry | crate::blueprint::UnitKind::Squad);
        if infantry {
            continue;
        }
        // Each effect is authored at its size (`_s`, `_m`, `_l`, `_2m`, a structure's own death
        // explosion); none is scaled.
        for death in &def.death_effects {
            let at = d.pose.local_to_world(Vec3n::from_vec3(death.offset));
            effects.write(SpawnEffect { pose: Pose { pos: at, ..d.pose }, ..SpawnEffect::at(death.effect.clone(), at) });
        }
        let effect = def.death_effects.iter().map(|e| e.effect.as_str()).collect::<Vec<_>>().join(", ");
        wrecked.write(Wrecked(tf.translation));
        let seed = (time.elapsed_secs() * 997.0) as usize + n;
        let husks = super::animation::husks(&data, &art);
        let husk = husks.get(seed % husks.len().max(1)).cloned();
        let team = d.team;
        let mut assets = ModelAssets { meshes: &mut meshes, materials: &mut team_mats, images: &mut images };
        debug!("{} destroyed at {:.0} (frame {}): effect {effect}, husk {husk:?}", d.def, tf.translation, frame.0);

        if let Some(model) = husk.as_ref().and_then(|h| library.get_variant(&data.archive, &data.materials, &art, h, &mut assets)) {
            let linger = def.decay_time.filter(|t| *t > 0.0).unwrap_or(HUSK_LINGER);
            let root = commands.spawn((*tf, Visibility::default(), Husk { age: 0.0, sink: d.height.to_f32().max(3.0), linger })).id();
            super::models::spawn_model(&mut commands, root, model, team, &mut bindposes);
            // The husk replaces the unit's model at once.
            for child in children.get(d.entity).into_iter().flat_map(|c| c.iter()).filter(|c| visuals.contains(*c)) {
                commands.entity(child).despawn();
            }
        } else if d.structure
            && let Ok(mut site) = commands.get_entity(d.entity)
        {
            // No husk: the building collapses into the ground.
            site.insert(Husk { age: HUSK_LINGER, sink: d.height.to_f32().max(8.0), linger: HUSK_LINGER });
        }
        let from_husk = husk.iter().flat_map(|h| [format!("{h}debriscluster"), format!("{h}_debriscluster")]);
        let generic = ["husk_debriscluster", "huskdebriscluster", "d2debriscluster", "d2_debriscluster"].map(|s| format!("{art}_{s}"));
        if let Some(cluster) = first_mesh(&data, from_husk.chain(generic)) {
            debug!("debris {cluster}");
            spawn_debris(&mut commands, &data, &mut effect_library, &mut library, &mut assets, &art, &cluster, tf, team, seed as u32);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn shatter(
    mut commands: Commands,
    mut requests: MessageReader<Shatter>,
    data: Res<GameData>,
    library: Option<ResMut<ModelLibrary>>,
    mut effect_library: ResMut<EffectLibrary>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut team_mats: ResMut<Assets<TeamMaterial>>,
    mut images: ResMut<Assets<Image>>,
    time: Res<Time>,
) {
    let Some(mut library) = library else { return };
    for (n, req) in requests.read().enumerate() {
        let mut assets = ModelAssets { meshes: &mut meshes, materials: &mut team_mats, images: &mut images };
        let seed = (time.elapsed_secs() * 991.0) as u32 + n as u32;
        // Props belong to the map: the neutral player's unpainted material set.
        spawn_debris(
            &mut commands,
            &data,
            &mut effect_library,
            &mut library,
            &mut assets,
            &req.cluster,
            &req.cluster,
            &req.pose.to_transform(req.scale.to_vec3()),
            PlayerId::NEUTRAL,
            seed,
        );
    }
}

/// Splits a debris-cluster mesh into its separate pieces and flings them from the wreck.
#[allow(clippy::too_many_arguments)]
fn spawn_debris(
    commands: &mut Commands,
    data: &GameData,
    effects: &mut EffectLibrary,
    library: &mut ModelLibrary,
    assets: &mut ModelAssets,
    art: &str,
    cluster: &str,
    tf: &Transform,
    team: PlayerId,
    seed: u32,
) {
    let Some(model) = library.get_variant(&data.archive, &data.materials, art, cluster, assets) else { return };
    let materials = model.materials(team);
    let pieces = effects.debris.entry(cluster.to_owned()).or_insert_with(|| {
        let Ok(set) = fbassets::load_mesh_set(&data.archive, &format!("{cluster}_mesh")) else { return Vec::new() };
        let mut pieces: Vec<(Mesh, Vec3, usize, f32)> = Vec::new();
        for (i, section) in set.sections.iter().enumerate() {
            pieces.extend(split_components(&section.mesh).into_iter().map(|(m, c, x)| (m, c, i, x)));
        }
        // The biggest pieces read best; tiny shards are dropped.
        pieces.sort_by(|a, b| b.3.total_cmp(&a.3));
        pieces.into_iter().take(MAX_DEBRIS).map(|(m, c, i, _)| (assets.meshes.add(m), c, i)).collect()
    });
    for (i, (mesh, center, section)) in pieces.iter().enumerate() {
        let Some(material) = materials.get(*section) else { continue };
        let r = |k: u32| hash(seed.wrapping_add(i as u32 * 7 + k));
        let outward = center.with_y(0.0).try_normalize().unwrap_or_else(|| Vec3::new(r(1) - 0.5, 0.0, r(2) - 0.5).normalize_or(Vec3::X));
        let dir = (outward + Vec3::Y * (0.8 + r(3))).normalize();
        let speed = 5.0 + 15.0 * r(4);
        commands.spawn((
            Mesh3d(mesh.clone()),
            MeshMaterial3d(material.clone()),
            Transform::from_translation(tf.transform_point(*center)).with_rotation(tf.rotation),
            Visibility::default(),
            DebrisPiece { velocity: tf.rotation * dir * speed, spin: Vec3::new(r(5) - 0.5, r(6) - 0.5, r(7) - 0.5) * 8.0, age: 0.0, resting: false },
        ));
    }
}

/// Connected pieces of a mesh, each recentred on its own centre (returned in model space),
/// with its extent for sorting.
fn split_components(mesh: &Mesh) -> Vec<(Mesh, Vec3, f32)> {
    let (Some(VertexAttributeValues::Float32x3(positions)), Some(indices)) = (mesh.attribute(Mesh::ATTRIBUTE_POSITION), mesh.indices()) else {
        return Vec::new();
    };
    let indices: Vec<usize> = indices.iter().collect();
    // Union-find over vertices joined by triangles.
    let mut parent: Vec<usize> = (0..positions.len()).collect();
    fn find(p: &mut [usize], mut x: usize) -> usize {
        while p[x] != x {
            p[x] = p[p[x]];
            x = p[x];
        }
        x
    }
    for tri in indices.chunks_exact(3) {
        let (a, b, c) = (find(&mut parent, tri[0]), find(&mut parent, tri[1]), find(&mut parent, tri[2]));
        parent[b] = a;
        parent[c] = a;
    }
    let mut groups: HashMap<usize, Vec<[usize; 3]>> = HashMap::new();
    for tri in indices.chunks_exact(3) {
        let root = find(&mut parent, tri[0]);
        groups.entry(root).or_default().push([tri[0], tri[1], tri[2]]);
    }
    let normals = match mesh.attribute(Mesh::ATTRIBUTE_NORMAL) {
        Some(VertexAttributeValues::Float32x3(n)) => Some(n),
        _ => None,
    };
    let uvs = match mesh.attribute(Mesh::ATTRIBUTE_UV_0) {
        Some(VertexAttributeValues::Float32x2(u)) => Some(u),
        _ => None,
    };
    groups
        .into_values()
        .filter_map(|tris| {
            let mut remap: HashMap<usize, u32> = HashMap::new();
            let mut verts: Vec<usize> = Vec::new();
            let mut new_indices = Vec::with_capacity(tris.len() * 3);
            for tri in &tris {
                for &v in tri {
                    let next = verts.len() as u32;
                    let id = *remap.entry(v).or_insert_with(|| {
                        verts.push(v);
                        next
                    });
                    new_indices.push(id);
                }
            }
            let (min, max) = verts.iter().fold((Vec3::MAX, Vec3::MIN), |(lo, hi), &v| {
                let p = Vec3::from(positions[v]);
                (lo.min(p), hi.max(p))
            });
            let center = (min + max) * 0.5;
            let extent = (max - min).length();
            if extent < 0.2 {
                return None;
            }
            let pos: Vec<[f32; 3]> = verts.iter().map(|&v| (Vec3::from(positions[v]) - center).to_array()).collect();
            let mut piece = Mesh::new(PrimitiveTopology::TriangleList, RenderAssetUsages::RENDER_WORLD)
                .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, pos)
                .with_inserted_indices(Indices::U32(new_indices));
            if let Some(n) = normals {
                piece.insert_attribute(Mesh::ATTRIBUTE_NORMAL, verts.iter().map(|&v| n[v]).collect::<Vec<_>>());
            } else {
                piece.compute_smooth_normals();
            }
            if let Some(u) = uvs {
                piece.insert_attribute(Mesh::ATTRIBUTE_UV_0, verts.iter().map(|&v| u[v]).collect::<Vec<_>>());
            }
            piece.generate_tangents().ok()?;
            Some((piece, center, extent))
        })
        .collect()
}

fn husks(mut commands: Commands, time: Res<Time>, mut q: Query<(Entity, &mut Transform, &mut Husk), Without<Dying>>) {
    let dt = time.delta_secs();
    for (e, mut tf, mut husk) in &mut q {
        husk.age += dt;
        if husk.age > husk.linger {
            tf.translation.y -= husk.sink / HUSK_SINK * dt;
            if husk.age > husk.linger + HUSK_SINK {
                commands.entity(e).despawn();
            }
        }
    }
}

/// Collapsing structures without a husk sink (their models do) while the simulation keeps them.
fn sink_dying_structures(time: Res<Time>, q: Query<(&Husk, &Children), With<Dying>>, mut visuals: Query<&mut Transform, With<ModelVisual>>) {
    for (husk, children) in &q {
        for child in children.iter() {
            if let Ok(mut tf) = visuals.get_mut(child) {
                tf.translation.y -= husk.sink / HUSK_SINK * time.delta_secs();
            }
        }
    }
}

fn debris(mut commands: Commands, time: Res<Time>, data: Res<GameData>, mut q: Query<(Entity, &mut Transform, &mut DebrisPiece)>) {
    let dt = time.delta_secs();
    for (e, mut tf, mut piece) in &mut q {
        piece.age += dt;
        if piece.age > DEBRIS_LIFE {
            tf.translation.y -= 0.5 * dt;
            if piece.age > DEBRIS_LIFE + 2.0 {
                commands.entity(e).despawn();
            }
            continue;
        }
        if piece.resting {
            continue;
        }
        piece.velocity.y -= GRAVITY * dt;
        tf.translation += piece.velocity * dt;
        let spin = piece.spin * dt;
        tf.rotation = Quat::from_euler(EulerRot::XYZ, spin.x, spin.y, spin.z) * tf.rotation;
        let ground = data.terrain().height_at_bevy(tf.translation.x, tf.translation.z);
        if tf.translation.y < ground {
            tf.translation.y = ground;
            // Bounce once with heavy losses, then settle.
            if piece.velocity.y.abs() > 3.0 {
                piece.velocity = Vec3::new(piece.velocity.x * 0.4, -piece.velocity.y * 0.3, piece.velocity.z * 0.4);
                piece.spin *= 0.5;
            } else {
                piece.resting = true;
            }
        }
    }
}

/// `CNC_POWER_SHOTS=0.5,1.5,4` (with `CNC_SCREENSHOT`): the camera goes to the first launched power's
/// target and screenshots are taken that many seconds after it strikes (unattended VFX checks).
fn power_screenshots(
    mut commands: Commands,
    target: Res<crate::ScreenTarget>,
    time: Res<Time>,
    mut launches: MessageReader<super::powers::Launch>,
    mut camera: Query<&mut crate::control::RtsCamera>,
    mut strike: Local<Option<f32>>,
    mut taken: Local<Vec<String>>,
) {
    let (Ok(spec), Some(path)) = (std::env::var("CNC_POWER_SHOTS"), std::env::var_os("CNC_SCREENSHOT")) else { return };
    if let (None, Some(launch)) = (*strike, launches.read().next()) {
        *strike = Some(time.elapsed_secs() + launch.delay.to_f32());
        for mut cam in &mut camera {
            cam.focus = launch.at.to_vec3();
            cam.distance = 110.0;
        }
    }
    let Some(at) = *strike else { return };
    for offset in spec.split(',').map(str::trim).filter(|s| !s.is_empty()) {
        let Ok(secs) = offset.parse::<f32>() else { continue };
        if time.elapsed_secs() >= at + secs && !taken.iter().any(|t| t == offset) {
            taken.push(offset.to_owned());
            let path = std::path::PathBuf::from(&path);
            let out = path.with_file_name(format!("{}_p{offset}.png", path.file_stem().unwrap_or_default().to_string_lossy()));
            commands.spawn(target.screenshot()).observe(bevy::render::view::screenshot::save_to_disk(out));
        }
    }
}

/// `CNC_DEATH_SHOTS=10,60,600`: screenshots that many frames after the first death, saved beside
/// `CNC_SCREENSHOT` with the offset appended (unattended checks of explosions, husks and debris).
fn death_screenshots(
    mut commands: Commands,
    target: Res<crate::ScreenTarget>,
    frame: Res<bevy::diagnostic::FrameCount>,
    mut wrecks: MessageReader<Wrecked>,
    mut camera: Query<&mut super::control::RtsCamera>,
    mut first: Local<Option<u32>>,
) {
    let (Ok(spec), Some(path)) = (std::env::var("CNC_DEATH_SHOTS"), std::env::var_os("CNC_SCREENSHOT")) else { return };
    // The first vehicle or structure destroyed; the camera centres on it.
    if let (None, Some(wreck)) = (*first, wrecks.read().next()) {
        *first = Some(frame.0);
        for mut cam in &mut camera {
            cam.focus = wreck.0;
        }
    }
    let Some(start) = *first else { return };
    for offset in spec.split(',').filter_map(|s| s.trim().parse::<u32>().ok()) {
        if frame.0 == start + offset {
            let path = std::path::PathBuf::from(&path);
            let out = path.with_file_name(format!("{}_d{offset}.png", path.file_stem().unwrap_or_default().to_string_lossy()));
            commands.spawn(target.screenshot()).observe(bevy::render::view::screenshot::save_to_disk(out));
        }
    }
}

/// `CNC_EFFECT_TEST=<effect blueprint>[,<effect>...]`: plays the effects side by side at the camera
/// focus every two seconds, pointing right on screen; the camera closes in unless `CNC_CAMERA` is set.
fn effect_test(time: Res<Time>, mut camera: Query<&mut super::control::RtsCamera>, mut effects: MessageWriter<SpawnEffect>, mut next: Local<f32>) {
    let Ok(names) = std::env::var("CNC_EFFECT_TEST") else { return };
    if time.elapsed_secs() < *next {
        return;
    }
    let first = *next == 0.0;
    *next = time.elapsed_secs() + 2.0;
    for mut cam in &mut camera {
        if first && std::env::var_os("CNC_CAMERA").is_none() {
            cam.distance = 45.0;
        }
        let (right, _) = super::control::screen_axes(cam.yaw);
        let names: Vec<&str> = names.split(',').map(str::trim).filter(|n| !n.is_empty()).collect();
        for (i, name) in names.iter().enumerate() {
            let at = cam.focus + right * (i as f32 - (names.len() as f32 - 1.0) / 2.0) * 12.0;
            effects.write(SpawnEffect::at(*name, Vec3n::from_vec3(at)).toward(Vec3n::from_vec3(right)));
        }
    }
}

/// `CNC_DIAG`: logs live emitters and particles once a second, and the emitters with the most.
fn effect_stats(time: Res<Time>, emitters: Query<(), With<EmitterState>>, particles: Query<(&Transform, &Particle)>, mut next: Local<f32>) {
    if std::env::var_os("CNC_DIAG").is_none() || time.elapsed_secs() < *next {
        return;
    }
    *next = time.elapsed_secs() + 1.0;
    let n = particles.iter().len();
    let avg = particles.iter().map(|(t, _)| t.translation).sum::<Vec3>() / n.max(1) as f32;
    let size = particles.iter().map(|(t, _)| t.scale.x.max(t.scale.y)).fold(0.0, f32::max);
    info!("effects: {} emitters, {n} particles (mean at {avg:.0}, largest {size:.1} m)", emitters.iter().len());
    let mut by_emitter: HashMap<&str, (usize, usize)> = HashMap::new();
    for (tf, p) in &particles {
        let entry = by_emitter.entry(p.def.name.rsplit('/').next().unwrap_or_default()).or_default();
        entry.0 += 1;
        entry.1 += usize::from(!tf.translation.is_finite());
    }
    let mut top: Vec<_> = by_emitter.into_iter().collect();
    top.sort_by_key(|(_, (n, _))| std::cmp::Reverse(*n));
    let top: Vec<String> =
        top.iter().take(6).map(|(name, (n, bad))| if *bad > 0 { format!("{name} {n} ({bad} not finite)") } else { format!("{name} {n}") }).collect();
    info!("effects by emitter: {}", top.join(", "));
}

#[cfg(test)]
mod library_tests {
    use super::*;

    #[test]
    fn an_effect_starts_only_under_its_instance_cap() {
        // fx_medwheeleddriving: MaxActiveInstanceCount 30 at every quality.
        assert!(admits(Some(30), 29));
        assert!(!admits(Some(30), 30));
        assert!(!admits(Some(0), 0));
        // No `EffectEntityData`: no cap.
        assert!(admits(None, 1000));
    }

    #[test]
    fn timed_bursts_play_once_even_on_a_source() {
        // em_eu_healturret_deploy_dust: Lifetime 0.1, no repeat, rate 80, on the turret.
        assert!(!runs_again(80.0, 0.1, false, true, REPEAT_LIMIT));
        // em_tracersrifle: Lifetime 2.01, no repeat, riding its bullet.
        assert!(!runs_again(1.0, 2.01, false, true, REPEAT_LIMIT));
    }

    #[test]
    fn endless_and_repeating_emitters_go_on_while_their_source_lives() {
        // em_commonsteam_steam: Lifetime 0 while the barracks produces.
        assert!(runs_again(4.0, 0.0, false, true, 0.0));
        // em_welding_sparks3: Lifetime 20, repeating.
        assert!(runs_again(20.0, 20.0, true, true, 0.0));
        // em_medwheeleddriving_dust: Lifetime 0, repeating; without a source only for a while.
        assert!(runs_again(1.0, 0.0, true, false, 3.0));
        assert!(!runs_again(1.0, 0.0, true, false, 0.0));
        // Without a rate the whole budget spawned at once.
        assert!(!runs_again(0.0, 0.0, true, true, REPEAT_LIMIT));
    }

    #[test]
    fn soft_fade_follows_size_and_multiplier() {
        assert_eq!(soft_fade_distance(4.0, 0.0), 2.0);
        assert_eq!(soft_fade_distance(4.0, 1.0), 4.0);
        assert_eq!(soft_fade_distance(4.0, -0.5), 1.0);
        // -1 and below: a hard edge.
        assert_eq!(soft_fade_distance(4.0, -1.0), 0.0);
        assert_eq!(soft_fade_distance(4.0, -1.5), 0.0);
    }
}

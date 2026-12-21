//! Effects units and structures carry, from their blueprints (`unit_effects`): driving dust and
//! exhaust while moving, build-up dust, welding and pouring over construction, steam and sparks
//! while producing, smoke and fire in damaged health states; and the material grid's movement
//! effects on a unit's bone-material bones. Also the level's ambient effects.
//!
//! Each running effect follows an anchor entity, a child of its bone (or of the unit, at the
//! component's offset); despawning the anchor stops the emitters and lets their particles fade.

use std::collections::HashMap;
use std::sync::Arc;

use bevy::prelude::*;

use super::animation::Dying;
use super::construction::UnderConstruction;
use super::effects::{EffectAssets, EffectLibrary, SpawnEffect};
use super::models::Rig;
use super::production::Producer;
use super::units::{Flying, Health, PlayerId, Speed, Unit};
use super::{GameData, ViewStep};
use crate::audio::patch::name_hash;
use crate::blueprint::UnitKind;
use crate::num::Vec3n;
use crate::unit_effects::{self, UnitEffects, When};

/// Below this speed (m/s) a vehicle counts as stopped.
const MOVING_SPEED: f32 = 0.5;
/// Highest a movement effect's source may be over the ground for it to run. Movement effects are
/// the ground's answer to something moving over it: wheel dust starts at bones 0.1 m up, and the
/// helicopter harvester's `fx_helo_movement` (on its `FX_BigCrate` bone) is also the material
/// grid's `TrackEffect` for that surface, made of a flat disc of dust (`SphereEvaluator` scaled 0.01
/// in Y) and a 0.1 m thick sheet. That bone hangs 2.45 m up with the helicopter on the ground and
/// 5.5-6.5 m up at its 10 m `AirCeiling`; the footage shows no dust under helicopters in flight.
const GROUND_EFFECT_HEIGHT: f32 = 3.0;

/// Whether a movement effect whose source is `height` metres over the ground runs.
fn reaches_ground(height: f32) -> bool {
    height <= GROUND_EFFECT_HEIGHT
}

pub fn plugin(app: &mut App) {
    app.init_resource::<Blueprints>()
        .add_systems(Startup, level_effects)
        .add_systems(Update, (attach, run).chain().in_set(ViewStep::React).before(super::effects::spawn_effects));
}

/// Effect wiring per unit blueprint, read on first use.
#[derive(Resource, Default)]
struct Blueprints(HashMap<String, Option<Arc<UnitEffects>>>);

/// A unit's attached and damage effects, with the anchor of each one running.
#[derive(Component)]
struct Carried {
    effects: Arc<UnitEffects>,
    attached: Vec<Option<Entity>>,
    damage: Vec<Option<Entity>>,
    /// Joints of the unit's rigs (the build rig too, while constructing) by name hash, rebuilt
    /// when its children change.
    bones: HashMap<u32, Entity>,
}

/// What a running effect follows.
#[derive(Component)]
struct Anchor;

#[allow(clippy::too_many_arguments)]
fn attach(
    mut commands: Commands,
    data: Res<GameData>,
    mut blueprints: ResMut<Blueprints>,
    mut library: ResMut<EffectLibrary>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut images: ResMut<Assets<Image>>,
    mut materials: ResMut<Assets<super::effects::ParticleMaterial>>,
    view: Res<super::ViewData>,
    mut surfaces: ResMut<super::weapon_fx::Surfaces>,
    units: Query<(Entity, &Unit), Added<Unit>>,
) {
    for (e, unit) in &units {
        let Some(def) = data.catalog.unit(&unit.def) else { continue };
        if matches!(def.kind, UnitKind::Infantry | UnitKind::Squad) {
            continue;
        }
        let effects = match blueprints.0.get(&unit.def) {
            Some(cached) => cached.clone(),
            None => {
                let Some(names) = library.names() else { continue };
                let grid = surfaces.grid(&data, &view, names);
                let loaded = unit_effects::load(&data.archive, names, &unit.def)
                    .map_err(|err| warn!("effects of {}: {err:#}", unit.def))
                    .ok()
                    .map(|mut fx| {
                        fx.attached.extend(bone_material_effects(def, grid));
                        fx
                    })
                    .filter(|fx| !fx.attached.is_empty() || !fx.damage.is_empty())
                    .map(Arc::new);
                if let Some(fx) = &loaded {
                    debug!("{}: {} attached, {} damage effects", unit.def, fx.attached.len(), fx.damage.len());
                    // Decode now: textures uploaded on the frame an effect starts would show late.
                    let mut assets = EffectAssets { meshes: &mut meshes, images: &mut images, materials: &mut materials };
                    for name in fx.attached.iter().map(|a| &a.effect).chain(fx.damage.iter().map(|d| &d.effect)) {
                        library.get(&data.archive, name, &mut assets);
                    }
                }
                blueprints.0.insert(unit.def.clone(), loaded.clone());
                loaded
            }
        };
        if let Some(effects) = effects {
            let (attached, damage) = (vec![None; effects.attached.len()], vec![None; effects.damage.len()]);
            commands.entity(e).insert(Carried { effects, attached, damage, bones: HashMap::new() });
        }
    }
}

/// `RtsBoneMaterialComponentData` effects: on each listed bone while the unit moves, the
/// component's own effect, else the material grid's track effect for its material on the ground
/// (the default material, see `crate::materials`).
fn bone_material_effects(def: &crate::blueprint::UnitDef, grid: Option<&crate::materials::MaterialGrid>) -> Vec<unit_effects::AttachedEffect> {
    let mut effects = Vec::new();
    for component in &def.bone_materials {
        let effect = component.effect.clone().or_else(|| grid?.relation(component.material, None)?.track.clone());
        let Some(effect) = effect else { continue };
        for bone in &component.bones {
            effects.push(unit_effects::AttachedEffect {
                effect: effect.clone(),
                bone: Some(name_hash(bone)),
                offset: Transform::IDENTITY,
                when: When::Moving,
            });
        }
    }
    effects
}

/// Starts and stops each unit's effects as its state changes.
#[allow(clippy::type_complexity)]
fn run(
    mut commands: Commands,
    data: Res<GameData>,
    mut fx: MessageWriter<SpawnEffect>,
    mut units: Query<(
        Entity,
        &Transform,
        &PlayerId,
        &Health,
        Option<&Speed>,
        Option<&UnderConstruction>,
        Option<&Producer>,
        Has<Dying>,
        Has<Flying>,
        &mut Carried,
        Option<Ref<Children>>,
    )>,
    anchors: Query<(), With<Anchor>>,
    rigs: Query<&Rig>,
    names: Query<&Name>,
    poses: Query<&GlobalTransform>,
) {
    for (e, tf, &team, health, speed, building, producer, dying, flying, mut carried, children) in &mut units {
        let carried = &mut *carried;
        let moving = speed.is_some_and(|s| s.0.abs().to_f32() > MOVING_SPEED);
        let producing = producer.is_some_and(|p| !p.queue.is_empty());
        let share = health.hp.to_f32() / health.max.to_f32().max(1.0);
        if let Some(children) = children.as_ref().filter(|c| c.is_changed()) {
            carried.bones = children
                .iter()
                .filter_map(|c| rigs.get(c).ok())
                .flat_map(|rig| rig.joints.iter())
                .filter_map(|&j| names.get(j).ok().map(|name| (name_hash(name.as_str()), j)))
                .collect();
        }
        let bones = &carried.bones;
        // Where an effect's source is now: its bone, else its place on the unit.
        let source = |bone_hash: Option<u32>, offset: &Transform| match bone_hash.and_then(|h| bones.get(&h)) {
            Some(&joint) => poses.get(joint).ok().map(GlobalTransform::translation),
            None => Some((*tf * *offset).translation),
        };
        let grounded = |at: Option<Vec3>| at.is_some_and(|at| reaches_ground(at.y - data.terrain().height_at_bevy(at.x, at.z)));
        let mut set = |slot: &mut Option<Entity>, on: bool, effect: &str, bone_hash: Option<u32>, offset: &Transform| {
            let alive = slot.is_some_and(|a| anchors.contains(a));
            if on && !alive {
                // On its bone while the current rig has it (build-up bones exist only on the
                // build rig), else at the component's place on the unit.
                let (parent, local, global) = match bone_hash {
                    Some(hash) => {
                        let Some((&joint, &global)) = bones.get(&hash).and_then(|j| Some((j, poses.get(*j).ok()?))) else { return };
                        // A joint spawned this frame has no pose yet; try again next frame.
                        if global == GlobalTransform::IDENTITY {
                            return;
                        }
                        (joint, Transform::IDENTITY, global)
                    }
                    None => (e, *offset, GlobalTransform::from(*tf * *offset)),
                };
                let anchor = commands.spawn((Anchor, local, global, ChildOf(parent))).id();
                *slot = Some(anchor);
                trace!("{e}: start {effect}");
                fx.write(SpawnEffect::at(effect, Vec3n::from_vec3(global.translation())).following(anchor).owned_by(team));
            } else if !on
                && let Some(anchor) = slot.take()
                && alive
            {
                commands.entity(anchor).despawn();
            }
        };
        let effects = carried.effects.clone();
        let Carried { attached, damage, .. } = carried;
        for (slot, a) in attached.iter_mut().zip(&effects.attached) {
            let on = !dying
                && match &a.when {
                    When::Always => true,
                    // Aircraft only raise dust where they skim the ground.
                    When::Moving => moving && (!flying || grounded(source(a.bone, &a.offset))),
                    When::Producing => producing && building.is_none(),
                    When::Ready => building.is_none(),
                    // Build-up dust and welding only while someone works on the site.
                    When::Building(keys) => building.is_some_and(|b| b.active && When::building_at(keys, b.progress.to_f32())),
                };
            set(slot, on, &a.effect, a.bone, &a.offset);
        }
        for (slot, d) in damage.iter_mut().zip(&effects.damage) {
            let on = !dying && building.is_none() && share > d.range.0 && share <= d.range.1;
            set(slot, on, &d.effect, None, &d.offset);
        }
    }
}

/// The level's ambient effects, running for the whole game.
fn level_effects(mut commands: Commands, view: Res<super::ViewData>, mut fx: MessageWriter<SpawnEffect>) {
    for (name, tf) in &view.level.effects {
        let anchor = commands.spawn((Anchor, *tf, GlobalTransform::from(*tf))).id();
        fx.write(SpawnEffect::at(name.clone(), Vec3n::from_vec3(tf.translation)).following(anchor));
    }
    debug!("{} ambient effects", view.level.effects.len());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn movement_effects_need_the_ground_close() {
        // fx_medwheeleddriving under au_mediumcannontank's movement component, 0.118 m up.
        assert!(reaches_ground(0.118));
        // eu_harvester's crate bone, the helicopter on the ground and at its 10 m `AirCeiling`.
        assert!(reaches_ground(2.45));
        assert!(!reaches_ground(5.45));
    }
}

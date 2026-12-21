//! Breakable map props (`RtsBreakableModelBlueprint`: cars, crates, boarded walls...). Each has the
//! blueprint's `MaxHealth`; explosions wear it down: a projectile's impact and a destroyed unit
//! set off the firing or dying unit's `ExplosionEntityData` blast (damage within its radius,
//! falling off past the inner radius), as Frostbite explosions break destructibles. Props with
//! `RtsServerDestructiblePropData` are also crushed by heavy vehicles driving over them, and by
//! structures placed on them when `AllowCrushOnStructurePlacement` is set. A broken prop plays its
//! detonation effect, sets off its own blast and is replaced by its debris clusters.
//!
//! Destructible trees are props too (see `trees`): blasts and structures break them like any
//! prop, vehicles by driving into them, and they fall instead of shattering.
//!
//! A prop that stands in the way of ground units is a runtime nav obstacle, cleared when it
//! breaks; the level's nav grid leaves such props out of its static obstacles. The movement code
//! reads what may pass through a prop from [`Prop::crushed_by`], [`Prop::broken_by`] and
//! [`Prop::cleared_by_structures`].

use bevy::prelude::*;

use crate::lookup::LookupMap;
use crate::num::{Num, Vec2n, Vec3n, n};
use crate::pose::{Basis, Pose};

use super::animation::Dying;
use super::command::SimIds;
use super::construction::{UnderConstruction, site_footprint};
use super::effects::{Shatter, SpawnEffect};
use super::trees::TreeSpec;
use super::units::footprint;
use super::units::{Structure, Unit};
use super::weapon_fx::ProjectileImpact;
use super::{GameData, Nav, SimId, Step};
use crate::blueprint::Blast;
use crate::nav::{Footprint, NavSettings};

/// A breakable prop.
#[derive(Component)]
#[require(crate::command::SimId)]
pub struct Prop {
    pub def: String,
    pub hp: Num,
    /// Ground footprint half extents (model space, X/Z) and centre offset.
    pub half: Vec2n,
    pub center: Vec3n,
    pub crushable: Option<String>,
    pub crush_on_placement: bool,
    /// Breaks when a crushing vehicle drives into it at this speed (m/s) or faster (trees).
    pub breaking_speed: Option<Num>,
    /// Where what last damaged it was (a blast's centre, a vehicle, a new structure).
    pub hit_from: Option<Vec3n>,
    /// Its runtime nav obstacle, removed when it breaks.
    pub obstacle: Option<Footprint>,
    /// The placement's scale, for the debris it leaves.
    pub scale: Vec3n,
}

impl Prop {
    /// Whether a ground unit with this `CrusherType` flattens it by driving over it: heavy
    /// crushers crush anything crushable, light ones only light props.
    pub fn crushed_by(&self, crusher: &str) -> bool {
        self.crushable.as_deref().is_some_and(|c| crushes(crusher, c))
    }

    /// Whether a ground unit with this `CrusherType` driving into it at `speed` (m/s) breaks it:
    /// trees give way to heavy crushers only. The data has no other say: a tree has no
    /// `CrushableType`, and every unit's collision body is keyframed (`MotionType_Fixed`), so the
    /// engine's impact rule (`ImpactThreshold`) never sees an impact. Generals' `ToppleUpdate`
    /// topples a tree for crusher levels above 1, its tanks', over the "proper" comparison with
    /// the tree's crushable level: here `HeavyCrusher` (tanks, the EU dozer), not `LightCrusher`
    /// (scouts, light trucks) or `NoCrushing` (infantry, the APC, hovering harvesters).
    pub fn broken_by(&self, crusher: &str, speed: Num) -> bool {
        self.breaking_speed.is_some_and(|min| crusher == "HeavyCrusher" && speed > Num::ZERO && speed >= min)
    }

    /// Whether a structure placed over it clears it.
    pub fn cleared_by_structures(&self) -> bool {
        self.crush_on_placement
    }
}

pub fn plugin(app: &mut App) {
    app.init_resource::<PropEntities>()
        .add_systems(Startup, spawn_props.before(super::players::MatchSetup))
        .add_systems(FixedUpdate, (impacts, death_blasts, crush, placement_crush, break_props).chain().in_set(Step::Late));
}

/// The level placement a prop stands for, by index in the level's placements.
#[derive(Component, Clone, Copy, Debug)]
pub struct PlacementIndex(pub u32);

/// Prop entities by level placement index: the view draws each placement on its prop.
#[derive(Resource, Default)]
pub struct PropEntities(LookupMap<u32, Entity>);

impl PropEntities {
    /// The entity of the level's placement `index`, if it became a prop.
    pub fn get(&self, index: usize) -> Option<Entity> {
        self.0.get(&u32::try_from(index).ok()?).copied()
    }
}

/// Damage a blast does at `distance` from its centre: full inside the inner radius, falling off
/// linearly to nothing at the outer one.
pub fn blast_damage(blast: &Blast, distance: Num) -> Num {
    let (damage, inner, radius) = (n(blast.damage), n(blast.inner_radius), n(blast.radius));
    if distance >= radius {
        Num::ZERO
    } else if distance <= inner {
        damage
    } else {
        damage * (radius - distance) / (radius - inner).max(Num::ratio(1, 1000))
    }
}

/// Whether a vehicle's `CrusherType` flattens a prop's `CrushableType`: heavy crushers crush
/// anything crushable, light ones only light props.
fn crushes(crusher: &str, crushable: &str) -> bool {
    match crusher {
        "HeavyCrusher" => true,
        "LightCrusher" => crushable == "LightCrushable",
        _ => false,
    }
}

/// Whether a ground point lies on the prop's footprint grown by `margin`.
fn covers(prop: &Prop, tf: &Pose, p: Vec3n, margin: Num) -> bool {
    let local = local_offset(prop, tf, p);
    local.x.abs() <= prop.half.x + margin && local.z.abs() <= prop.half.y + margin
}

/// A point relative to the prop's footprint centre, in the prop's frame.
fn local_offset(prop: &Prop, tf: &Pose, p: Vec3n) -> Vec3n {
    Basis::of(tf).inverse().apply(p - tf.pos) - prop.center
}

/// Whether the level's object made from `blueprint` is a breakable prop.
pub fn is_breakable(data: &crate::blueprint::UnitCatalog, blueprint: &str) -> bool {
    data.unit(blueprint).is_some_and(|d| d.destructible.is_some() && d.max_health.is_some_and(|h| n(h) > Num::ZERO))
}

/// Whether a prop of this mesh and size (Bevy-space bounds, scaled) would stand in ground units'
/// way: the nav grid's rule for level props (`nav::obstacle_outlines`; crushable `_cpc_` props
/// and `_cf_` foliage are driven over).
pub fn blocks_ground(mesh: &str, size: Vec3n) -> bool {
    let s = NavSettings::default();
    let name = mesh.rsplit('/').next().unwrap_or(mesh);
    !["_cpc_", "_cf_", "scatter", "decal"].iter().any(|k| name.contains(k))
        && size.x.max(size.z) >= s.min_obstacle_extent
        && size.y >= s.min_obstacle_height
}

/// The level's breakable objects and destructible trees become props, sized from their meshes'
/// bounds; those in ground units' way become runtime nav obstacles.
pub fn spawn_props(mut commands: Commands, data: Res<GameData>, mut nav: ResMut<Nav>, mut ids: ResMut<SimIds>, mut entities: ResMut<PropEntities>) {
    let mut obstacles = Vec::new();
    for (index, placement) in (0..).zip(&data.level.placements) {
        let transform = placement.transform;
        let scale = Vec3n::from_vec3(transform.scale);
        if let Some(tree) = &placement.tree {
            // The stem's collision is a thin capsule; blasts and vehicles reach it a little wider.
            let half = Vec2n::splat(n(tree.stem_width).max(Num::ratio(1, 4)));
            let prop = Prop {
                def: placement.blueprint.clone().unwrap_or_default(),
                hp: n(tree.stem_hitpoints).max(Num::ONE),
                half,
                center: Vec3n::ZERO,
                crushable: None,
                crush_on_placement: true,
                breaking_speed: Some(n(tree.breaking_speed())),
                hit_from: None,
                obstacle: None,
                scale,
            };
            let e = commands
                .spawn((ids.allocate(), Pose::from_transform(&transform), transform, prop, TreeSpec(tree.clone()), PlacementIndex(index)))
                .id();
            entities.0.insert(index, e);
            continue;
        }
        let Some(blueprint) = placement.blueprint.as_deref() else { continue };
        let def = data.catalog.unit(blueprint);
        let (Some(destructible), Some(hp)) =
            (def.and_then(|d| d.destructible.as_ref()), def.and_then(|d| d.max_health).map(n).filter(|h| *h > Num::ZERO))
        else {
            continue;
        };
        let Ok((lo, hi)) = crate::fbassets::mesh_bounds(&data.archive, &placement.mesh) else { continue };
        let (lo, hi) = (Vec3n::from_vec3(lo), Vec3n::from_vec3(hi));
        let id = ids.allocate();
        let extent = hi - lo;
        let size = Vec3n::new(extent.x * scale.x.abs(), extent.y * scale.y.abs(), extent.z * scale.z.abs());
        let obstacle = blocks_ground(&placement.mesh, size).then(|| footprint(lo, hi, &Pose::from_transform(&transform)));
        if let Some(fp) = obstacle {
            obstacles.push((id.0, fp, true));
        }
        let prop = Prop {
            def: blueprint.to_owned(),
            hp,
            half: (extent * Num::HALF).xz(),
            center: (lo + hi) * Num::HALF,
            crushable: destructible.crushable.clone(),
            crush_on_placement: destructible.crush_on_placement,
            breaking_speed: None,
            hit_from: None,
            obstacle,
            scale,
        };
        let e = commands.spawn((id, Pose::from_transform(&transform), transform, prop, PlacementIndex(index))).id();
        entities.0.insert(index, e);
    }
    nav.0.set_prop_obstacles(&obstacles);
}

fn hit_props(props: &mut Query<(Entity, &SimId, &Pose, &mut Prop)>, blast: &Blast, at: Vec3n) {
    for (_, _, tf, mut prop) in props.iter_mut() {
        let local = local_offset(&prop, tf, at);
        // Distance from the blast to the footprint's edge.
        let outside = Vec2n::new((local.x.abs() - prop.half.x).max(Num::ZERO), (local.z.abs() - prop.half.y).max(Num::ZERO)).length();
        let damage = blast_damage(blast, outside);
        if damage > Num::ZERO {
            prop.hp = prop.hp.saturating_sub(damage);
            prop.hit_from = Some(at);
        }
    }
}

/// Shots set off the firing unit's blast where they land.
fn impacts(data: Res<GameData>, mut impacts: MessageReader<ProjectileImpact>, mut props: Query<(Entity, &SimId, &Pose, &mut Prop)>) {
    for impact in impacts.read() {
        if let Some(blast) = data.catalog.unit(&impact.unit).and_then(|d| d.blast.as_ref()) {
            hit_props(&mut props, blast, impact.at);
        }
    }
}

/// Destroyed units set off their blast.
fn death_blasts(data: Res<GameData>, dying: Query<(&Unit, &Pose), Added<Dying>>, mut props: Query<(Entity, &SimId, &Pose, &mut Prop)>) {
    for (unit, tf) in &dying {
        if let Some(blast) = data.catalog.unit(&unit.def).and_then(|d| d.blast.as_ref()) {
            hit_props(&mut props, blast, tf.pos);
        }
    }
}

/// Crushers flatten the props they drive over.
fn crush(data: Res<GameData>, units: Query<(&Unit, &Pose), Without<Structure>>, mut props: Query<(Entity, &SimId, &Pose, &mut Prop)>) {
    for (unit, tf) in &units {
        let Some(crusher) = data.catalog.unit(&unit.def).and_then(|d| d.movement.as_ref()).map(|m| m.crusher.as_str()) else { continue };
        if crusher == "NoCrushing" {
            continue;
        }
        for (_, _, ptf, mut prop) in &mut props {
            if prop.hp > Num::ZERO && prop.crushed_by(crusher) && covers(&prop, ptf, tf.pos, unit.radius * Num::HALF) {
                prop.hp = Num::ZERO;
                prop.hit_from = Some(tf.pos);
            }
        }
    }
}

/// Whether ground point `p` lies within a footprint grown by `margin`.
fn in_footprint(fp: &Footprint, p: Vec2n, margin: Num) -> bool {
    let d = p - fp.center;
    let half = fp.half_extents;
    let (sin, cos) = fp.angle.sin_cos();
    // Local X runs along (cos, -sin) in (x, z), local Z along (sin, cos).
    let local = Vec2n::new(cos * d.x - sin * d.y, sin * d.x + cos * d.y);
    local.x.abs() <= half.x + margin && local.y.abs() <= half.y + margin
}

/// Structures placed on props that allow it flatten them: props under the site's footprint, or
/// whose own footprint takes in its centre.
fn placement_crush(
    data: Res<GameData>,
    sites: Query<(&Pose, &Unit), Added<UnderConstruction>>,
    mut props: Query<(Entity, &SimId, &Pose, &mut Prop)>,
) {
    for (tf, unit) in &sites {
        let site = data.catalog.unit(&unit.def).map(|def| site_footprint(def, None, tf));
        for (_, _, ptf, mut prop) in &mut props {
            let under = site.as_ref().is_some_and(|fp| in_footprint(fp, ptf.pos.xz(), prop.half.max_element()));
            if prop.cleared_by_structures() && (under || covers(&prop, ptf, tf.pos, unit.pick_radius)) {
                prop.hp = Num::ZERO;
                prop.hit_from = Some(tf.pos);
            }
        }
    }
}

/// Broken props explode, set off their own blast and turn into debris (trees fall instead), and
/// clear their nav obstacle.
fn break_props(
    mut commands: Commands,
    data: Res<GameData>,
    mut nav: ResMut<Nav>,
    mut props: Query<(Entity, &SimId, &Pose, &mut Prop)>,
    trees: Query<(), With<TreeSpec>>,
    mut effects: MessageWriter<SpawnEffect>,
    mut shatter: MessageWriter<Shatter>,
) {
    let broken: Vec<(Entity, SimId, Pose, Vec3n, String, Option<Footprint>)> = props
        .iter()
        .sort::<&SimId>()
        .filter(|(.., p)| p.hp <= Num::ZERO)
        .map(|(e, id, tf, p)| (e, *id, *tf, p.scale, p.def.clone(), p.obstacle))
        .collect();
    let cleared: Vec<_> = broken.iter().filter_map(|(_, id, _, _, _, obstacle)| obstacle.map(|fp| (id.0, fp, false))).collect();
    nav.0.set_prop_obstacles(&cleared);
    for (e, ..) in &broken {
        // A fallen tree stays; its obstacle is gone for good.
        if let Ok((.., mut prop)) = props.get_mut(*e) {
            prop.obstacle = None;
        }
    }
    for (e, _, transform, scale, id, _) in broken {
        if trees.contains(e) {
            continue;
        }
        commands.entity(e).despawn();
        let Some(def) = data.catalog.unit(&id) else { continue };
        debug!("{} broke at {:.0}", id.rsplit('/').next().unwrap_or(&id), transform.pos.to_vec3());
        if let Some((effect, _)) = &def.death_effect {
            effects.write(SpawnEffect::at(effect.clone(), transform.pos));
        }
        for cluster in def.destructible.iter().flat_map(|d| &d.debris) {
            shatter.write(Shatter { cluster: cluster.clone(), pose: transform, scale });
        }
        if let Some(blast) = &def.blast {
            for (other, _, otf, mut prop) in props.iter_mut().sort::<&SimId>() {
                if other != e && prop.hp > Num::ZERO {
                    prop.hp = prop.hp.saturating_sub(blast_damage(blast, otf.pos.distance(transform.pos)));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::num::Angle;

    #[test]
    fn blast_falls_off_past_the_inner_radius() {
        // The civilian car's explosion: 100 damage, inner radius 10 m, blast radius 20 m.
        let car = Blast { effect: None, damage: 100.0, inner_radius: 10.0, radius: 20.0 };
        assert_eq!(blast_damage(&car, Num::ZERO), Num::int(100));
        assert_eq!(blast_damage(&car, Num::int(10)), Num::int(100));
        assert_eq!(blast_damage(&car, Num::int(15)), Num::int(50));
        assert_eq!(blast_damage(&car, Num::int(20)), Num::ZERO);
        assert_eq!(blast_damage(&car, Num::int(30)), Num::ZERO);
    }

    fn prop(crushable: Option<&str>, breaking_speed: Option<Num>) -> Prop {
        Prop {
            def: String::new(),
            hp: Num::int(100),
            half: Vec2n::splat(Num::ONE),
            center: Vec3n::ZERO,
            crushable: crushable.map(str::to_owned),
            crush_on_placement: false,
            breaking_speed,
            hit_from: None,
            obstacle: None,
            scale: Vec3n::new(Num::ONE, Num::ONE, Num::ONE),
        }
    }

    #[test]
    fn heavy_crushers_flatten_what_light_ones_cannot() {
        assert!(crushes("HeavyCrusher", "HeavyCrushable"));
        assert!(!crushes("LightCrusher", "HeavyCrushable"));
        assert!(crushes("LightCrusher", "LightCrushable"));
        assert!(!crushes("NoCrushing", "LightCrushable"));
        // The boarded wall is `HeavyCrushable`.
        let wall = prop(Some("HeavyCrushable"), None);
        assert!(wall.crushed_by("HeavyCrusher") && !wall.crushed_by("LightCrusher"));
        assert!(!wall.broken_by("HeavyCrusher", Num::int(10)));
    }

    #[test]
    fn heavy_crushers_break_trees_by_driving_into_them_and_lighter_units_do_not() {
        // A palm breaks at any speed (no impact threshold in its data).
        let palm = prop(None, Some(Num::ZERO));
        // The EU medium tank is a `HeavyCrusher`, the GLA scout a `LightCrusher`, riflemen
        // `NoCrushing`.
        assert!(palm.broken_by("HeavyCrusher", Num::int(3)));
        assert!(!palm.broken_by("LightCrusher", Num::int(3)));
        assert!(!palm.broken_by("NoCrushing", Num::int(3)));
        assert!(!palm.broken_by("HeavyCrusher", Num::ZERO));
        assert!(!palm.crushed_by("HeavyCrusher"));
        // A tree with a threshold needs the speed.
        let stiff = prop(None, Some(Num::int(10)));
        assert!(!stiff.broken_by("HeavyCrusher", Num::int(9)));
        assert!(stiff.broken_by("HeavyCrusher", Num::int(10)));
    }

    #[test]
    fn a_turned_footprint_takes_in_what_lies_under_it() {
        // A 20 × 10 m site turned a quarter: 10 m across in x, 20 m along z.
        let fp = Footprint {
            center: Vec2n::new(Num::int(100), Num::int(50)),
            half_extents: Vec2n::new(Num::int(10), Num::int(5)),
            angle: Angle::wrap(Num::FRAC_PI_2),
        };
        let at = |x, z| Vec2n::new(n(x), n(z));
        assert!(in_footprint(&fp, at(104.0, 59.0), Num::ZERO));
        assert!(!in_footprint(&fp, at(109.0, 50.0), Num::ZERO));
        assert!(in_footprint(&fp, at(105.2, 50.0), Num::ratio(1, 4)));
        assert!(!in_footprint(&fp, at(100.0, 61.0), Num::ratio(1, 4)));
    }

    #[test]
    fn only_solid_props_of_some_size_block_ground_units() {
        // A 4 × 2 × 3 m shed blocks; the same as a crushable `_cpc_` prop or foliage does not.
        let size = |x, y, z| Vec3n::new(n(x), n(y), n(z));
        let shed = size(4.0, 3.0, 2.0);
        assert!(blocks_ground("_rts/art/civilian/x/glob_shed_01_mesh", shed));
        assert!(!blocks_ground("_rts/art/civilian/x/glob_cpc_shed_01_mesh", shed));
        assert!(!blocks_ground("_rts/art/civilian/x/afri_cf_tree_palm_01_mesh", shed));
        // Under 3 m across, or under 1.2 m tall, it doesn't.
        assert!(!blocks_ground("_rts/art/civilian/x/glob_crate_mesh", size(2.9, 3.0, 2.0)));
        assert!(!blocks_ground("_rts/art/civilian/x/glob_crate_mesh", size(4.0, 1.1, 2.0)));
    }
}

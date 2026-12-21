//! Unit components and spawning units from the game's blueprint catalog.

use bevy::prelude::*;

use crate::num::{Num, Vec2n, Vec3n, n};
use crate::pose::{Basis, Pose};

use super::air::{Airfield, Jet};
use super::ammo::Ammo;
use super::command::SimIds;
use super::garrison::{Garrison, Garrisonable};
use super::models::{Look, Models};
use super::production::Producer;
use super::repair::Repairer;
use super::{GameData, Nav};
use crate::blueprint::{Armor, UnitDef, UnitKind, WeaponDef};
use crate::nav::Footprint;

pub use super::players::PlayerId;

#[derive(Component)]
#[require(crate::command::SimId)]
pub struct Unit {
    /// Blueprint id in the catalog.
    pub def: String,
    /// m/s; 0 for structures.
    pub speed: Num,
    /// rad/s.
    pub turn_rate: Num,
    pub turret_speed: Num,
    pub radius: Num,
    /// Horizontal extent of the model, for picking; the movement radius is often much smaller.
    pub pick_radius: Num,
    pub height: Num,
}

#[derive(Component)]
pub struct Health {
    pub hp: Num,
    pub max: Num,
}

impl Health {
    /// Loses `damage` health; past the range it stays at the end rather than wrapping (a dead
    /// unit hit hard must not come back to life).
    pub fn take(&mut self, damage: Num) {
        self.hp = self.hp.saturating_sub(damage);
    }
}

#[derive(Component)]
pub struct Armored(pub Armor);

impl WeaponSlot {
    /// A weapon as a unit gets it, waiting out its first-shot delay.
    pub fn new(def: &WeaponDef) -> WeaponSlot {
        let stats = WeaponStats::of(def);
        WeaponSlot { def: def.clone(), stats, cooldown: stats.first_shot_delay }
    }

    /// Whether the weapon's target class (`Ground`, `Air`, `AllTargets`) includes this target.
    pub fn hits(&self, air: bool) -> bool {
        match self.def.target.as_str() {
            "Ground" => !air,
            "Air" => air,
            _ => true,
        }
    }
}

pub struct WeaponSlot {
    /// The blueprint's weapon: its name, target class and damage bonuses. The rules read its
    /// numbers from `stats`.
    pub def: WeaponDef,
    pub stats: WeaponStats,
    /// Seconds until the next shot.
    pub cooldown: Num,
}

/// Projectile speed for hitscan-like weapons without a projectile in the data, m/s.
pub const DEFAULT_PROJECTILE_SPEED: Num = Num::int(400);

/// A weapon's numbers as the rules use them, read from its blueprint when the unit gets it;
/// veterancy changes them.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WeaponStats {
    pub range: Num,
    /// Seconds between shots.
    pub rate_of_fire: Num,
    /// Damage of one hit before bonuses, whole points.
    pub damage: Num,
    /// Seconds from launch to damage for direct-damage weapons (0 otherwise).
    pub damage_delay: Num,
    pub first_shot_delay: Num,
    /// m/s, for shots whose visuals name none.
    pub projectile_speed: Num,
}

impl WeaponStats {
    pub fn of(def: &WeaponDef) -> WeaponStats {
        WeaponStats {
            range: n(def.range),
            rate_of_fire: n(def.rate_of_fire),
            damage: Num::from_int(def.damage),
            damage_delay: if def.direct_damage { n(def.damage_delay).max(Num::ZERO) } else { Num::ZERO },
            first_shot_delay: n(def.first_shot_delay),
            projectile_speed: def.projectile_speed.map(n).filter(|s| *s > Num::ZERO).unwrap_or(DEFAULT_PROJECTILE_SPEED),
        }
    }
}

#[derive(Component)]
pub struct Weapons(pub Vec<WeaponSlot>);

impl Weapons {
    pub fn max_range(&self) -> Num {
        self.0.iter().map(|w| w.stats.range).fold(Num::ZERO, Num::max)
    }

    /// Longest range of the weapons that can hit an airborne (`air`) or ground target.
    pub fn range_against(&self, air: bool) -> Num {
        self.0.iter().filter(|w| w.hits(air)).map(|w| w.stats.range).fold(Num::ZERO, Num::max)
    }
}

#[derive(Component, Default)]
pub struct MoveTarget(pub Option<Vec3n>);

#[derive(Component, Default)]
pub struct AttackTarget(pub Option<Entity>);

/// The attack target was ordered; automatic targeting leaves it alone.
#[derive(Component)]
pub struct ForcedTarget;

/// Weapons stay silent: a plane on the ground, or a garrison that may not shoot.
#[derive(Component)]
pub struct HoldFire;

/// Weapons fire only at targets within this cone around the unit's facing (cosine of the
/// half-angle): planes' drive-by weapons, garrison windows.
#[derive(Component, Clone, Copy, Debug)]
pub struct FireArc {
    pub cos_half: Num,
}

impl FireArc {
    pub fn covers(&self, forward: Vec2n, to_target: Vec2n) -> bool {
        forward.normalize_or_zero().dot(to_target.normalize_or_zero()) >= self.cos_half
    }
}

/// Metres added to every weapon's range, e.g. shooting from a garrison.
#[derive(Component, Clone, Copy, Debug)]
pub struct RangeBonus(pub Num);

/// Current ground speed in m/s.
#[derive(Component, Default)]
pub struct Speed(pub Num);

/// A unit that constructs the structures in its blueprint's build list.
#[derive(Component)]
pub struct Builder;

/// Ground area of a model's bounds placed with `transform`.
pub fn footprint(min: Vec3n, max: Vec3n, transform: &Pose) -> Footprint {
    let center = transform.pos + Basis::of(transform).apply((min + max) * Num::HALF);
    let half = (max - min) * Num::HALF;
    Footprint { center: center.xz(), half_extents: Vec2n::new(half.x, half.z), angle: transform.yaw }
}

/// An aircraft: flies straight over obstacles at `cruise` metres above the ground, climbing
/// there from the pad before it moves.
#[derive(Component)]
pub struct Flying {
    pub cruise: Num,
    pub altitude: Num,
}

impl Flying {
    /// Airborne enough to leave the pad.
    pub fn up(&self) -> bool {
        self.altitude >= self.cruise * Num::ratio(3, 5)
    }
}

/// The tick a unit last moved without travelling (out of a tunnel, through a door): the view
/// shows it where it is rather than gliding it there.
#[derive(Component, Clone, Copy, Debug)]
pub struct Teleported(pub u64);

/// Buildings: attackable, never moved or selected for orders.
#[derive(Component)]
pub struct Structure;

pub fn plugin(app: &mut App) {
    app.init_resource::<Models>();
}

/// Whether a weapon fires on its own; one-shot sortie weapons use a 9999 s rate of fire.
pub fn auto_fires(w: &WeaponDef) -> bool {
    n(w.range) > Num::ZERO && n(w.rate_of_fire) < Num::int(1000) && w.damage > 0
}

/// Per-unit stats taken from the blueprint, with fallbacks for data the catalog lacks.
fn unit_components(def: &UnitDef, radius: Num, height: Num) -> (Unit, Health, Armored, Weapons) {
    let movement = def.movement.as_ref();
    let positive = |r: &Num| *r > Num::ZERO;
    let unit = Unit {
        def: def.id.clone(),
        speed: movement.map_or(Num::ZERO, |m| n(m.speed)),
        turn_rate: movement.map(|m| n(m.turn_rate)).filter(positive).unwrap_or(Num::int(3)),
        turret_speed: def.turret.as_ref().map(|t| n(t.yaw_speed_deg) * Num::PI / Num::int(180)).filter(positive).unwrap_or(Num::ratio(5, 2)),
        radius: movement.map(|m| n(m.radius)).filter(positive).unwrap_or(radius),
        pick_radius: radius,
        height,
    };
    let max = def.max_health.map_or(Num::int(500), n);
    // Weapons that start disabled wait for an upgrade to switch them on.
    let weapons = def.weapons.iter().filter(|w| w.enabled && auto_fires(w)).map(WeaponSlot::new).collect();
    (unit, Health { hp: max, max }, Armored(def.armor.clone().unwrap_or_default()), Weapons(weapons))
}

/// Spawns a unit of `def` for `team`, with the model it is drawn with (see [`Look`]).
pub fn spawn_unit(
    commands: &mut Commands,
    data: &GameData,
    nav: &mut Nav,
    models: &mut Models,
    ids: &mut SimIds,
    def: &UnitDef,
    team: PlayerId,
    pose: Pose,
) -> Option<Entity> {
    // A one-member squad kept whole (GLA's worker) looks like its member: the squad's own mesh is
    // an untextured placeholder.
    let look = match &def.squad[..] {
        [member] => data.catalog.unit(&member.unit).filter(|m| m.art_path.is_some()).unwrap_or(def),
        _ => def,
    };
    let model = models.get_unit(&data.archive, &data.materials, look)?;
    let (unit, health, armor, weapons) = unit_components(def, model.footprint_radius(), model.max.y);
    // Its id now, for the navigation grid to know it by.
    let id = ids.allocate();
    let root = commands
        .spawn((
            id,
            pose,
            Look { key: model.key.clone(), team },
            team,
            unit,
            health,
            armor,
            weapons,
            MoveTarget::default(),
            AttackTarget::default(),
            Speed::default(),
            super::combat::Volleys::default(),
        ))
        .id();
    let builds = def.production.as_ref().is_some_and(|p| !p.build_list.is_empty());
    let researches = def.production.as_ref().is_some_and(|p| !p.research.is_empty());
    let structure = def.kind == UnitKind::Structure;
    if structure {
        commands.entity(root).insert(Structure);
        nav.0.set_obstacle(id.0, &footprint(model.min, model.max, &pose), true);
    } else if def.fixed_wing {
        // Planes start parked; see `air`.
        commands.entity(root).insert((Jet::new(def), HoldFire, super::air::drive_by_arc()));
    } else if def.kind == UnitKind::Aircraft {
        let cruise = def.movement.as_ref().map_or(Num::ZERO, |m| n(m.air_ceiling));
        commands.entity(root).insert(Flying { cruise: if cruise > Num::ZERO { cruise } else { Num::int(16) }, altitude: Num::ZERO });
    }
    if !structure && builds {
        // Mobile units with a build list (construction units) place structures instead.
        commands.entity(root).insert(Builder);
    } else if builds || researches {
        // Structures build and research; some vehicles research their own upgrades.
        if let Some(producer) = Producer::of(data, def, &pose, model.footprint_radius() + Num::int(40)) {
            commands.entity(root).insert(producer);
        }
    }
    let mut entity = commands.entity(root);
    if let Some(ammo) = &def.ammo {
        entity.insert(Ammo::new(ammo));
    }
    if def.airfield
        && let Some(p) = def.production.as_ref().filter(|p| !p.exclusive.is_empty())
    {
        entity.insert(Airfield::new(&p.exclusive, def.natural_rally.map(Vec3n::from_vec3)));
    }
    if let Some(garrison) = def.garrison.as_ref().filter(|g| g.enabled) {
        let door = super::garrison::door_point(model.door().map(|(at, _)| at), Vec3n::from_vec3(garrison.point), model.min, model.max);
        entity.insert(Garrison::new(garrison, door));
    }
    if let Some(size) = def.garrison_size {
        entity.insert(Garrisonable(size));
    }
    if let Some(repair) = &def.repair {
        entity.insert(Repairer::new(repair));
    }
    if model.skeleton().and_then(super::weapon_fx::turret_bone).is_some() {
        entity.insert(super::movement::Turret::default());
    }
    Some(root)
}

pub fn start_position(data: &GameData, index: usize) -> Vec3n {
    let fallback = [Vec3n::new(Num::ZERO, Num::ZERO, Num::int(300)), Vec3n::new(Num::ZERO, Num::ZERO, Num::int(-300))];
    data.level.start_position(index).unwrap_or(fallback[index % 2])
}

/// The closest point to `p` where a unit of `radius` fits, searching outward in rings.
pub fn nearest_passable(nav: &Nav, p: Vec2n, radius: Num) -> Vec2n {
    let step = nav.cell();
    for ring in 0..40 {
        let r = Num::from_int(ring) * step;
        let samples = (ring * 8).max(1);
        for i in 0..samples {
            let q = p + Vec2n::from_angle(Num::from_int(i) / Num::from_int(samples) * Num::TAU) * r;
            if nav.passable(q, radius) {
                return q;
            }
        }
    }
    p
}

//! Weapon visuals as the rules use them: how many projectiles a volley fires and when, and where
//! each barrel sits on the unit in its rig's bind pose, turned with its turret; and the fire and
//! impact events the view plays its effects from. Each unit type's visuals are read from the data
//! when it first appears.

use std::collections::BTreeMap;

use bevy::prelude::*;

use crate::num::{Angle, Num, Vec3n, n};
use crate::pose::{Basis, Pose, rotate_y};

use super::effects::AssetNames;
use super::models::ModelInfo;
use super::units::{PlayerId, Unit};
use super::{GameData, Step};
use crate::weapon_visuals::{Resolver, ShotVisual, WeaponVisual, name_hash};

pub fn plugin(app: &mut App) {
    app.init_resource::<WeaponFx>()
        .add_message::<WeaponFired>()
        .add_message::<ProjectileImpact>()
        .add_systems(FixedUpdate, resolve.before(Step::Combat));
}

/// Trail for projectiles whose weapon names none.
pub const FALLBACK_TRAIL: &str = "_rts/art/vfx/common_vfx/weapons/tracer/fx_tracers";

/// One projectile of a volley: which barrel and shot config it comes from, and when it leaves.
#[derive(Clone, Copy, Debug, Default)]
pub struct Launch {
    /// Seconds after the volley starts.
    pub delay: Num,
    pub barrel: u32,
    pub shot: u32,
    /// The barrel's first projectile of the volley (fire effects that play once per volley).
    pub first: bool,
}

/// A weapon launched a projectile.
#[derive(Message)]
pub struct WeaponFired {
    /// Unit blueprint and weapon name (as in the attack-range specs).
    pub unit: String,
    pub weapon: String,
    pub launch: Launch,
    pub team: PlayerId,
    /// The barrel's mount, where muzzle effects are placed from.
    pub mount: Vec3n,
    /// Where the projectile starts, and its direction.
    pub at: Vec3n,
    pub dir: Vec3n,
    pub projectile: Entity,
}

/// A projectile reached its target, or the ground near it.
#[derive(Message)]
pub struct ProjectileImpact {
    pub unit: String,
    pub weapon: String,
    pub launch: Launch,
    pub at: Vec3n,
    /// What was hit (`Entity::PLACEHOLDER`: the ground).
    pub target: Entity,
}

/// Shots in a volley, at most.
const MAX_LAUNCHES: usize = 32;

/// Weapon visuals of every unit type seen so far, by blueprint and weapon name.
#[derive(Resource, Default)]
pub struct WeaponFx {
    pub units: BTreeMap<String, BTreeMap<String, WeaponVisual>>,
    /// Unit types to load without a unit on the map (test harness).
    pub pending: Vec<String>,
}

impl WeaponFx {
    pub fn visual(&self, unit: &str, weapon: &str) -> Option<&WeaponVisual> {
        self.units.get(unit)?.get(weapon)
    }

    /// How fast the weapon's projectile falls, m/s² (lobbed shells arc by this; straight-flying
    /// missiles don't).
    pub fn drop(&self, unit: &str, weapon: &str) -> Num {
        self.visual(unit, weapon).and_then(WeaponVisual::projectile).filter(|p| !p.straight).map_or(Num::ZERO, |p| (-n(p.gravity)).max(Num::ZERO))
    }

    pub fn shot(&self, unit: &str, weapon: &str, barrel: u32, shot: u32) -> Option<&ShotVisual> {
        self.visual(unit, weapon)?.barrels.get(barrel as usize)?.shots.get(shot as usize)
    }

    /// The projectiles of one volley: every enabled barrel's shots, each after its spawn delay, its
    /// repeats spaced by intervals drawn with `rand` (uniform in 0..1). Empty for unknown weapons.
    pub fn volley(&self, unit: &str, weapon: &str, mut rand: impl FnMut() -> Num) -> Vec<Launch> {
        let mut launches = Vec::new();
        let barrels = self.visual(unit, weapon).map_or(&[][..], |v| &v.barrels);
        let all_off = barrels.iter().all(|b| !b.enabled);
        for (b, barrel) in (0..).zip(barrels).filter(|(_, b)| b.enabled || all_off) {
            for (s, shot) in (0..).zip(&barrel.shots) {
                let mut delay = n(shot.delay);
                let (shortest, longest) = (n(shot.interval.0), n(shot.interval.1));
                for k in 0..=shot.repeat {
                    launches.push(Launch { delay, barrel: b, shot: s, first: s == 0 && k == 0 });
                    delay += shortest + (longest - shortest) * rand();
                }
            }
        }
        launches.truncate(MAX_LAUNCHES);
        launches
    }

    /// Where a barrel is: its bone's place in the rig's bind pose (turned with the turret, by
    /// `turret` about it, when the bone rides it), else its component's place on the unit.
    pub fn muzzle(&self, unit: &str, weapon: &str, barrel: u32, tf: &Pose, model: Option<&ModelInfo>, turret: Angle) -> Option<Vec3n> {
        let mount = self.visual(unit, weapon)?.barrels.get(barrel as usize)?.mount;
        let skeleton = model.and_then(ModelInfo::skeleton);
        let place = |local: Vec3n| tf.pos + Basis::of(tf).apply(local);
        if let (Some(hash), Some(skeleton)) = (mount.bone, skeleton)
            && let Some(bone) = skeleton.names.iter().position(|n| name_hash(n) == hash)
        {
            let bind = |bone: usize| Vec3n::from_vec3(skeleton.model[bone].w_axis.truncate());
            let mut at = bind(bone);
            if let Some(pivot) = turret_bone(skeleton).filter(|t| rides(skeleton, bone, *t)) {
                let pivot = bind(pivot);
                at = pivot + rotate_y(at - pivot, turret);
            }
            return Some(place(at));
        }
        let position = Vec3n::from_vec3(mount.position);
        (position != Vec3n::ZERO).then(|| place(position))
    }
}

/// How far off a shot's miss lands when fired from `distance` away: its near miss radius up to
/// the near distance, growing linearly to the far radius at the far distance.
pub fn miss_radius(shot: &ShotVisual, distance: Num) -> Num {
    let [near, near_at, far, far_at] = shot.miss.map(n);
    if far_at <= near_at {
        return near;
    }
    near + (far - near) * ((distance - near_at) / (far_at - near_at).max(Num::ratio(1, 1000))).clamp(Num::ZERO, Num::ONE)
}

/// A skeleton's `turret` bone.
pub fn turret_bone(skeleton: &crate::anim::Skeleton) -> Option<usize> {
    skeleton.names.iter().position(|n| n.eq_ignore_ascii_case("turret"))
}

/// Whether `bone` is `ancestor` or hangs under it.
fn rides(skeleton: &crate::anim::Skeleton, bone: usize, ancestor: usize) -> bool {
    let mut at = Some(bone);
    while let Some(b) = at {
        if b == ancestor {
            return true;
        }
        at = skeleton.parents.get(b).copied().flatten();
    }
    false
}

/// Reads each new unit type's weapon visuals.
fn resolve(mut fx: ResMut<WeaponFx>, data: Res<GameData>, names: Option<Res<AssetNames>>, units: Query<&Unit, Added<Unit>>) {
    let new: Vec<String> = units.iter().map(|u| u.def.clone()).chain(std::mem::take(&mut fx.pending)).collect();
    for def in new {
        if fx.units.contains_key(&def) {
            continue;
        }
        let visuals = match names.as_ref().and_then(|n| n.0.as_ref()) {
            Some(index) => Resolver::new(&data.archive, index).unit(&def).unwrap_or_default().into_iter().collect(),
            None => BTreeMap::new(),
        };
        debug!("{def}: weapon visuals for {:?}", visuals.keys().collect::<Vec<_>>());
        fx.units.insert(def, visuals);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn misses_spread_wider_from_farther_away() {
        // 2 m off up to 10 m away, 6 m off from 50 m on.
        let shot = ShotVisual { miss: [2.0, 10.0, 6.0, 50.0], ..default() };
        assert_eq!(miss_radius(&shot, Num::ZERO), Num::int(2));
        assert_eq!(miss_radius(&shot, Num::int(10)), Num::int(2));
        assert_eq!(miss_radius(&shot, Num::int(30)), Num::int(4));
        assert_eq!(miss_radius(&shot, Num::int(90)), Num::int(6));
        // No far distance past the near one: the near radius throughout.
        let flat = ShotVisual { miss: [3.0, 10.0, 6.0, 10.0], ..default() };
        assert_eq!(miss_radius(&flat, Num::int(40)), Num::int(3));
    }
}

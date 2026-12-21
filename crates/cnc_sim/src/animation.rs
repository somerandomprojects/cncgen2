//! What the rules tell the rigs' animation: weapons firing, hits, factory doors, deaths and work
//! clips; and the lengths of the game's clips, where a rule waits for one (a door opening, a
//! death playing out).

use bevy::prelude::*;

use super::units::{AttackTarget, Health, MoveTarget, PlayerId, Speed, Weapons};
use super::{GameData, SimTick, Step, ticks};
use crate::anim::{ActorClip, AntLibrary, ClipRole};
use crate::blueprint::{UnitDef, UnitKind};
use crate::lookup::LookupMap;
use crate::num::{Num, Vec3n, n};
use crate::pose::Pose;

pub fn plugin(app: &mut App) {
    app.add_message::<Fired>()
        .add_message::<RollingOut>()
        .add_message::<Hit>()
        .add_message::<Died>()
        .init_resource::<ClipTimes>()
        .add_systems(PreStartup, load_library)
        .add_systems(FixedUpdate, despawn_dead.in_set(Step::Late));
}

/// A unit's weapon fired this tick; plays its attack clip.
#[derive(Message)]
pub struct Fired(pub Entity);

/// A shot landed on a unit, coming from `from`; plays its directional hit reaction.
#[derive(Message)]
pub struct Hit {
    pub target: Entity,
    pub from: Vec3n,
}

/// A production structure is about to release a unit; plays its door clip.
#[derive(Message)]
pub struct RollingOut(pub Entity);

/// A unit was destroyed: what the view needs to blow it up, leave a husk and throw debris, even
/// once the unit itself is gone.
#[derive(Message, Clone, Debug)]
pub struct Died {
    pub entity: Entity,
    pub def: String,
    pub pose: Pose,
    pub team: PlayerId,
    pub structure: bool,
    pub radius: Num,
    pub height: Num,
}

/// A destroyed unit playing out its death; it no longer takes part in the game and is removed on
/// tick `until`.
#[derive(Component)]
pub struct Dying {
    pub until: u64,
    /// Owner, for colouring what the unit leaves behind.
    pub team: PlayerId,
    /// The player whose unit destroyed it, if known.
    pub killer: Option<PlayerId>,
}

/// Gameplay asks a unit's rig to play a named clip in place of its usual pose: a harvester
/// gathering or unloading, a pumping or dry derrick, a structure switched off by low power.
#[derive(Component, Clone, Debug, PartialEq)]
pub struct WorkClip {
    /// Clip name endings to try, in order of preference (`_pica`, `_looping`).
    pub suffixes: &'static [&'static str],
    pub looping: bool,
    /// Seconds the work takes; a longer clip is sped up to fit.
    pub fit: Option<Num>,
    /// Clip name endings played once before the work clip (a construction unit deploying its
    /// crane) and once after it ends (stowing it), where the rig has them.
    pub intro: &'static [&'static str],
    pub outro: &'static [&'static str],
}

impl WorkClip {
    pub fn looping(suffixes: &'static [&'static str]) -> Self {
        WorkClip { suffixes, looping: true, fit: None, intro: &[], outro: &[] }
    }

    /// Plays once and holds its last pose.
    pub fn once(suffixes: &'static [&'static str]) -> Self {
        WorkClip { suffixes, looping: false, fit: None, intro: &[], outro: &[] }
    }

    pub fn fitted(suffixes: &'static [&'static str], seconds: Num, looping: bool) -> Self {
        WorkClip { suffixes, looping, fit: Some(seconds), intro: &[], outro: &[] }
    }
}

#[derive(Resource)]
pub struct Ant(pub Option<AntLibrary>);

/// The rig name a model's clips are filed under: its own, else its folder's. Squad members
/// (`gu_rebelsoldier01`) share the clips of their folder rig (`GU_RebelSoldier_*`).
fn clip_rig(ant: &AntLibrary, art_path: &str) -> Option<String> {
    let (dir, _) = art_path.rsplit_once('/')?;
    let folder_rig = format!("{dir}/{}", dir.rsplit('/').next()?);
    [art_path.to_owned(), folder_rig].into_iter().find(|rig| !ant.clips_for_unit(rig).is_empty())
}

/// A model's clips and what each is for: those filed under its rig's name and, for infantry,
/// those its blueprint's animation actor plays. Most infantry have few clips of their own; the
/// actor's proxy bank gives them shared sets (`RifleShared_RunFwd`, `EliteShared_*`) keyed on the
/// same joint names, which play on the unit's skeleton by name.
pub fn rig_clips(ant: &AntLibrary, art_path: &str, def: Option<&UnitDef>) -> Vec<ActorClip> {
    let actor = def.filter(|d| d.kind == UnitKind::Infantry).and_then(|d| d.anim).map(|a| (a.actor, a.root));
    let rig = clip_rig(ant, art_path).unwrap_or_else(|| art_path.to_owned());
    ant.unit_clips(&rig, actor)
}

/// The blueprint a model was loaded for (its art path is the model's key).
pub fn model_def<'a>(data: &'a GameData, model: &str) -> Option<&'a UnitDef> {
    data.catalog.units.values().find(|d| d.art_path.as_deref() == Some(model))
}

pub fn load_library(mut commands: Commands, data: Res<GameData>) {
    let library = AntLibrary::load(&data.archive).map_err(|e| warn!("animation package: {e:#}")).ok();
    commands.insert_resource(Ant(library));
}

/// Clip lengths by rig and what was asked for, looked up once.
#[derive(Resource, Default)]
pub struct ClipTimes(LookupMap<(String, &'static [&'static str]), Option<Num>>);

impl ClipTimes {
    /// Seconds of the first clip of `def`'s rig whose name ends in one of `suffixes`.
    pub fn ending(&mut self, ant: &Ant, def: Option<&UnitDef>, suffixes: &'static [&'static str]) -> Option<Num> {
        let (Some(ant), Some(def)) = (ant.0.as_ref(), def) else { return None };
        let art = def.art_path.as_deref()?;
        *self.0.get_or_insert_with((art.to_owned(), suffixes), || {
            let clips = rig_clips(ant, art, Some(def));
            let name = suffixes.iter().find_map(|s| clips.iter().find(|c| c.name.to_ascii_lowercase().ends_with(s)))?;
            ant.decode(&name.name).ok().map(|c| n(c.duration))
        })
    }

    /// Seconds of `def`'s death clip: the death clip whose name's last part starts `DieA`, else
    /// `Die`, else its first, as the view picks it.
    pub fn death(&mut self, ant: &Ant, def: Option<&UnitDef>) -> Option<Num> {
        const KEY: &[&str] = &["<death>"];
        let (Some(ant), Some(def)) = (ant.0.as_ref(), def) else { return None };
        let art = def.art_path.as_deref()?;
        *self.0.get_or_insert_with((art.to_owned(), KEY), || {
            let mut deaths: Vec<(String, Num)> = rig_clips(ant, art, Some(def))
                .into_iter()
                .filter(|c| c.role == ClipRole::Death)
                .filter_map(|c| ant.decode(&c.name).ok().filter(|d| !d.additive).map(|d| (c.name, n(d.duration))))
                .collect();
            deaths.sort_by(|a, b| a.0.cmp(&b.0));
            let suffix = |name: &str| name.to_ascii_lowercase().rsplit('_').next().unwrap_or_default().to_owned();
            ["diea", "die"].iter().find_map(|p| deaths.iter().find(|(n, _)| suffix(n).starts_with(p))).or(deaths.first()).map(|(_, d)| *d)
        })
    }
}

/// Seconds a structure without a husk takes to collapse into the ground, and the time after.
pub const COLLAPSE_SECS: Num = Num::ratio(7, 2);

/// Husk models a unit's art leaves behind (`_huska`..`_huskc`), as the data ships them.
pub fn husks(data: &GameData, art: &str) -> Vec<String> {
    ["huska", "huskb", "huskc"].iter().map(|h| format!("{art}_{h}")).filter(|n| data.archive.res.contains_key(&format!("{n}_mesh"))).collect()
}

/// Ticks a destroyed unit lingers: a vehicle or structure with a husk is replaced by it at once;
/// a structure without one collapses for [`COLLAPSE_SECS`]; anything else plays out its death
/// clip and a second more. At least one tick, so the view always sees it die.
pub fn death_ticks(data: &GameData, ant: &Ant, clips: &mut ClipTimes, def: Option<&UnitDef>, structure: bool) -> u64 {
    let infantry = def.is_some_and(|d| matches!(d.kind, UnitKind::Infantry | UnitKind::Squad));
    let husk = !infantry && def.and_then(|d| d.art_path.as_deref()).is_some_and(|art| !husks(data, art).is_empty());
    let secs = if husk {
        Num::ZERO
    } else if structure {
        COLLAPSE_SECS
    } else {
        clips.death(ant, def).map_or(Num::ZERO, |d| d + Num::ONE)
    };
    ticks(secs).max(1)
}

/// Destroyed units leave the game for good when their time is up.
fn despawn_dead(mut commands: Commands, tick: Res<SimTick>, dying: Query<(Entity, &super::SimId, &Dying)>) {
    for (e, ..) in dying.iter().sort::<&super::SimId>().filter(|(.., d)| tick.0 >= d.until) {
        commands.entity(e).despawn();
    }
}

/// What a destroyed unit stops being: an owner's unit with orders, weapons and health.
pub type Lifeless = (PlayerId, Weapons, AttackTarget, MoveTarget, Health, super::movement::Route);

/// Marks a unit dead: it plays out its death and stops taking part.
pub fn kill(commands: &mut Commands, e: Entity, dying: Dying) {
    commands.entity(e).remove::<Lifeless>().insert((dying, Speed(Num::ZERO)));
}

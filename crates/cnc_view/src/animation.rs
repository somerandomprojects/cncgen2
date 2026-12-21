//! Plays the game's own animation clips on unit and structure rigs, driven by gameplay state:
//! idle/move/attack/death for units, construction for building sites, doors for factories and
//! the charge cycle of superweapons.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use bevy::animation::{AnimationClip, AnimationPlayer, graph::AnimationNodeIndex, transition::AnimationTransitions};
use bevy::prelude::*;

use super::client::Selected;
use super::models::{ModelLibrary, Rig};
use super::powers::Superweapon;
use super::sites::{BuildRig, SiteProgress};
use super::units::{Speed, Unit};
use super::{GameData, ViewStep};
use crate::anim::{ActorClip, AntLibrary, ClipData, ClipRole, ClipTag, Skeleton, signal_at};
pub use cnc_sim::animation::*;

/// Crossfade between looping states.
const BLEND: Duration = Duration::from_millis(250);
/// Idle seconds before a unit plays a "bored" variation.
const BORED_AFTER: f32 = 12.0;
/// Name endings of the clip a unit moves with, in order of preference.
const MOVE_CLIPS: &[&str] = &["mova", "mov", "runfwd"];
/// Name endings of the pose a unit attacks in. Soldiers that aim (APA's elite flame soldier) hold
/// an aiming pose (`_AtnA_forAiming`, the middle of their aim blend space) under an additive
/// attack, rather than a whole-body attack clip.
const ATTACK_CLIPS: &[&str] = &["atka", "atk", "foraiming"];

/// Clip graph and node indices per model, built once.
#[derive(Resource, Default)]
struct RigClips(HashMap<String, Option<Arc<Clips>>>);

struct Clip {
    name: String,
    node: AnimationNodeIndex,
    duration: f32,
    /// Playback speed at the unit's full speed, for locomotion.
    rate: f32,
    /// Signals the clip sets as it plays (the harvester's crate showing and hiding).
    tags: Vec<ClipTag>,
}

struct Clips {
    graph: Handle<AnimationGraph>,
    by_role: HashMap<ClipRole, Vec<Clip>>,
    other: Vec<Clip>,
    /// Additive clips (vehicle recoil, hit reactions), layered over whatever pose plays.
    overlays: HashMap<ClipRole, Vec<Clip>>,
}

impl Clips {
    /// The role's clip whose name suffix starts with one of `prefixes` (in order of preference).
    fn exact(&self, role: ClipRole, prefixes: &[&str]) -> Option<&Clip> {
        let list = self.by_role.get(&role)?;
        prefixes.iter().find_map(|p| list.iter().find(|c| c.name.to_ascii_lowercase().rsplit('_').next().is_some_and(|s| s.starts_with(p))))
    }

    /// Like [`Clips::exact`], falling back to the role's first clip.
    fn pick(&self, role: ClipRole, prefixes: &[&str]) -> Option<&Clip> {
        self.exact(role, prefixes).or_else(|| self.by_role.get(&role)?.first())
    }

    /// The overlay of `role` whose name suffix is one of `suffixes` (in order), else its first.
    fn overlay(&self, role: ClipRole, suffixes: &[&str]) -> Option<&Clip> {
        let list = self.overlays.get(&role)?;
        let suffix = |c: &Clip| c.name.to_ascii_lowercase().rsplit('_').next().map(str::to_owned);
        suffixes.iter().find_map(|s| list.iter().find(|c| suffix(c).as_deref() == Some(*s))).or_else(|| list.first())
    }

    fn ending(&self, suffix: &str) -> Option<&Clip> {
        self.other.iter().chain(self.by_role.values().flatten()).find(|c| c.name.to_ascii_lowercase().ends_with(suffix))
    }

    fn named(&self, needle: &str) -> Option<&Clip> {
        self.other.iter().chain(self.by_role.values().flatten()).find(|c| c.name.to_ascii_lowercase().contains(needle))
    }

    fn by_node(&self, node: AnimationNodeIndex) -> Option<&Clip> {
        self.other.iter().chain(self.by_role.values().flatten()).find(|c| c.node == node)
    }
}

impl Animator {
    /// The name and role of the heaviest non-additive clip the player is playing.
    pub fn playing(&self, player: &AnimationPlayer) -> Option<(&str, ClipRole)> {
        let other = self.clips.other.iter().map(|c| (c, ClipRole::Other));
        let clips = other.chain(self.clips.by_role.iter().flat_map(|(role, list)| list.iter().map(|c| (c, *role))));
        clips
            .filter_map(|(c, role)| player.animation(c.node).map(|a| (c, role, a.weight())))
            .filter(|(_, _, w)| *w > 0.0)
            .max_by(|a, b| a.2.total_cmp(&b.2))
            .map(|(c, role, _)| (c.name.as_str(), role))
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Pose {
    Idle,
    Bored,
    Move,
    Attack,
    /// A full-body hit reaction.
    Hit,
    Door,
    /// A supply center taking in the crate a harvester dropped.
    Collect,
    Death,
    Build,
    Work,
}

/// Nodes of the game's superweapon state flow (`SuperWeapon_SF` in the animation package), driven
/// by the structure's `ChargeSuperWeapon`, `ReadyToFireSuperWeapon` and `FireSuperWeapon` signals.
/// One-shot nodes move on when their clip ends. The flow's `ResetSuperWeapon` branches
/// (`Chrg2Reset`, `Fire2Reset`) have no trigger here: nothing resets a countdown without firing.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Charge {
    /// `SWeapon_CoolDwn`, the start node.
    CoolDown,
    /// `SWeapon_Trans2Charge`.
    PowerUp,
    /// `SWeapon_Charging`.
    Charging,
    /// `SWeapon_Trans2Firing`.
    ReadyUp,
    /// `SWeapon_Ready2Fire`.
    Ready,
    /// `SWeapon_Fire`.
    Fire,
    /// `SWeapon_Trans2PwrDwn`.
    PowerDown,
}

impl Charge {
    /// Clip-name endings the node plays (first found wins) and whether it loops.
    fn clip(self) -> (&'static [&'static str], bool) {
        match self {
            Charge::CoolDown => (&["_off", "_start"], true),
            Charge::PowerUp => (&["_pwru1"], false),
            Charge::Charging => (&["_pwru2"], true),
            Charge::ReadyUp => (&["_rdy1"], false),
            Charge::Ready => (&["_rdy2"], true),
            Charge::Fire => (&["_fira"], false),
            Charge::PowerDown => (&["_pwrd"], false),
        }
    }

    /// The flow's transitions.
    fn next(self, charging: bool, ready: bool, fire: bool, clip_done: bool) -> Charge {
        match self {
            Charge::CoolDown if ready => Charge::Ready,
            Charge::CoolDown if charging => Charge::PowerUp,
            Charge::PowerUp if clip_done => Charge::Charging,
            Charge::Charging if ready => Charge::ReadyUp,
            Charge::ReadyUp if clip_done => Charge::Ready,
            Charge::Ready if fire => Charge::Fire,
            Charge::Fire if clip_done => Charge::PowerDown,
            Charge::PowerDown if clip_done => Charge::CoolDown,
            node => node,
        }
    }
}

/// Playback state of one animated visual.
#[derive(Component)]
pub struct Animator {
    clips: Arc<Clips>,
    pose: Option<Pose>,
    /// One-shot clips (door, bored) and attack bursts hold until this time.
    busy_until: f32,
    idle_since: f32,
    /// When the current attack loop started, to end bursts on a cycle boundary.
    attack_start: f32,
    /// Playing overlays and when each ends.
    overlays: Vec<(AnimationNodeIndex, f32)>,
    /// The work clip playing, if any, and when it starts (after its intro).
    work: Option<AnimationNodeIndex>,
    work_from: Option<f32>,
    /// The clip to play once the work ends, and its length.
    outro: Option<(AnimationNodeIndex, f32)>,
    /// Superweapon flow node and when its clip ends.
    charge: Option<(Charge, f32)>,
}

pub fn plugin(app: &mut App) {
    app.init_resource::<RigClips>()
        .add_message::<CrateDropped>()
        .add_systems(Update, attach_rigs.after(super::sites::show_sites).in_set(ViewStep::React))
        .add_systems(Update, (start_death, drive, show_crates).chain().in_set(ViewStep::Presentation))
        .add_systems(PostUpdate, hide_crates.after(bevy::app::AnimationSystems).before(bevy::transform::TransformSystems::Propagate));
}

/// Decodes a rig's clips into one graph. Turret, gun pitch and wheel bones are masked out of
/// every clip so the procedural aiming and wheel spin keep control of them.
fn build_clips(
    ant: &AntLibrary,
    art_path: &str,
    clips: Vec<ActorClip>,
    skeleton: &Skeleton,
    clip_assets: &mut Assets<AnimationClip>,
    graphs: &mut Assets<AnimationGraph>,
) -> Option<Arc<Clips>> {
    let decoded: Vec<(ClipData, f32)> = clips
        .into_iter()
        .filter_map(|c| match ant.decode(&c.name) {
            Ok(data) => Some((ClipData { role: c.role, ..data }, c.rate)),
            Err(e) => {
                warn!("clip {}: {e:#}", c.name);
                None
            }
        })
        .collect();
    if decoded.is_empty() {
        return None;
    }
    const PROCEDURAL_GROUP: u32 = 0;
    let mut graph = AnimationGraph::new();
    // Poses blend under `base`; additive clips add on top of it. The base must be the additive
    // node's first input.
    let add = graph.add_additive_blend(1.0, graph.root);
    let base = graph.add_blend(1.0, add);
    for (i, name) in skeleton.names.iter().enumerate() {
        let name = name.to_ascii_lowercase();
        if name == "turret" || name == "pitch" || name.starts_with("wheel") || name.contains("propellor") {
            graph.add_target_to_mask_group(skeleton.target_id(i), PROCEDURAL_GROUP);
        }
    }
    let mut by_role: HashMap<ClipRole, Vec<Clip>> = HashMap::new();
    let mut other = Vec::new();
    let mut overlays: HashMap<ClipRole, Vec<Clip>> = HashMap::new();
    for (clip, rate) in decoded {
        let (bevy_clip, parent) = if clip.additive { (clip.to_bevy_additive(skeleton), add) } else { (clip.to_bevy(skeleton), base) };
        let node = graph.add_clip_with_mask(clip_assets.add(bevy_clip), 1 << PROCEDURAL_GROUP, 1.0, parent);
        let tags = ant.clip_tags(&clip.name);
        let entry = Clip { name: clip.name, node, duration: clip.duration, rate, tags };
        match (clip.additive, clip.role) {
            (true, role) => overlays.entry(role).or_default().push(entry),
            (false, ClipRole::Other) => other.push(entry),
            (false, role) => by_role.entry(role).or_default().push(entry),
        }
    }
    for list in by_role.values_mut() {
        list.sort_by(|a, b| a.name.cmp(&b.name));
    }
    debug!(
        "{art_path}: clips {:?}, other {}, overlays {:?}",
        by_role.iter().map(|(r, l)| (*r, l.len())).collect::<Vec<_>>(),
        other.len(),
        overlays.iter().map(|(r, l)| (*r, l.len())).collect::<Vec<_>>()
    );
    Some(Arc::new(Clips { graph: graphs.add(graph), by_role, other, overlays }))
}

/// Gives each new rig an animation player over its joints, if the rig has clips.
#[allow(clippy::too_many_arguments)]
fn attach_rigs(
    mut commands: Commands,
    ant: Res<Ant>,
    data: Res<GameData>,
    library: Option<Res<ModelLibrary>>,
    mut cache: ResMut<RigClips>,
    mut clip_assets: ResMut<Assets<AnimationClip>>,
    mut graphs: ResMut<Assets<AnimationGraph>>,
    time: Res<Time>,
    rigs: Query<(Entity, &Rig), Added<Rig>>,
) {
    let (Some(ant), Some(library)) = (ant.0.as_ref(), library) else { return };
    if std::env::var_os("CNC_NO_ANIM").is_some() {
        return;
    }
    for (visual, rig) in &rigs {
        // Units sharing a rig can play different actors (the APA rifleman and its leader).
        let clips = cache
            .0
            .entry(rig.model.clone())
            .or_insert_with(|| {
                let skeleton = library.peek(&rig.model)?.skeleton()?;
                let clips = rig_clips(ant, &rig.art_path, model_def(&data, &rig.model));
                build_clips(ant, &rig.art_path, clips, skeleton, &mut clip_assets, &mut graphs)
            })
            .clone();
        let (Some(clips), Some(skeleton)) = (clips, library.peek(&rig.model).and_then(|m| m.skeleton())) else { continue };
        skeleton.attach_animation(&mut commands, &rig.joints, visual);
        commands.entity(visual).insert((
            AnimationPlayer::default(),
            AnimationGraphHandle(clips.graph.clone()),
            AnimationTransitions::new(),
            Animator {
                clips,
                pose: None,
                busy_until: 0.0,
                idle_since: time.elapsed_secs(),
                attack_start: 0.0,
                overlays: Vec::new(),
                work: None,
                work_from: None,
                outro: None,
                charge: None,
            },
        ));
    }
}

/// Unit state a rig's pose depends on.
type UnitState<'a> =
    (Option<&'a Speed>, Option<&'a Unit>, Has<Dying>, Option<&'a SiteProgress>, &'a Transform, Option<&'a WorkClip>, Option<&'a Superweapon>);

/// Hit reaction for a shot from `from`, by quadrant (`HitFL`, `HitRR`, ...) where the rig has them.
fn hit_suffixes(tf: &Transform, from: Vec3) -> [&'static str; 4] {
    // Units face -Z; +X is their right.
    let local = tf.rotation.inverse() * (from - tf.translation);
    match (local.z <= 0.0, local.x < 0.0) {
        (true, true) => ["hitfl", "hitf", "hitl", "hitzero"],
        (true, false) => ["hitfr", "hitf", "hitr", "hitzero"],
        (false, true) => ["hitrl", "hitb", "hitl", "hitzero"],
        (false, false) => ["hitrr", "hitb", "hitr", "hitzero"],
    }
}

/// Starts an additive overlay unless it is already playing.
fn play_overlay(anim: &mut Animator, player: &mut AnimationPlayer, node: AnimationNodeIndex, duration: f32, now: f32) {
    if anim.overlays.iter().any(|(n, _)| *n == node) {
        return;
    }
    player.start(node);
    anim.overlays.push((node, now + duration));
}

/// Picks each rig's pose from its unit's state and plays the matching clip.
#[allow(clippy::too_many_arguments)]
fn drive(
    time: Res<Time>,
    mut fired: MessageReader<Fired>,
    mut rolling: MessageReader<RollingOut>,
    mut hits: MessageReader<Hit>,
    mut dropped: MessageReader<CrateDropped>,
    mut rigs: Query<(&ChildOf, &mut Animator, &mut AnimationPlayer, &mut AnimationTransitions, Has<BuildRig>)>,
    units: Query<UnitState>,
) {
    let now = time.elapsed_secs();
    let fired: Vec<Entity> = fired.read().map(|f| f.0).collect();
    let rolling: Vec<Entity> = rolling.read().map(|r| r.0).collect();
    let hits: HashMap<Entity, Vec3> = hits.read().map(|h| (h.target, h.from.to_vec3())).collect();
    let dropped: Vec<Entity> = dropped.read().map(|d| d.depot).collect();
    for (parent, mut anim, mut player, mut transitions, is_build_rig) in &mut rigs {
        let root = parent.parent();
        let Ok((speed, unit, dying, site, tf, work, superweapon)) = units.get(root) else { continue };

        let finished: Vec<AnimationNodeIndex> = anim.overlays.iter().filter(|(_, end)| now >= *end).map(|(n, _)| *n).collect();
        for node in finished {
            player.stop(node);
        }
        anim.overlays.retain(|(_, end)| now < *end);
        let fired_now = fired.contains(&root);
        if !dying {
            if fired_now && let Some(c) = anim.clips.overlay(ClipRole::Attack, &["atka"]) {
                let (node, duration) = (c.node, c.duration);
                play_overlay(&mut anim, &mut player, node, duration, now);
            }
            if let Some(from) = hits.get(&root)
                && !anim.overlays.iter().any(|(n, _)| anim.clips.overlays.get(&ClipRole::Hit).is_some_and(|l| l.iter().any(|c| c.node == *n)))
                && let Some(c) = anim.clips.overlay(ClipRole::Hit, &hit_suffixes(tf, *from))
            {
                let (node, duration) = (c.node, c.duration);
                play_overlay(&mut anim, &mut player, node, duration, now);
            }
        }

        if is_build_rig {
            if let (Some(site), Some(clip)) = (site, anim.clips.pick(ClipRole::Build, &["blda"])) {
                let node = clip.node;
                let t = site.shown.clamp(0.0, 1.0) * clip.duration;
                if anim.pose != Some(Pose::Build) {
                    transitions.play(&mut player, node, Duration::ZERO).pause();
                    anim.pose = Some(Pose::Build);
                }
                if let Some(active) = player.animation_mut(node) {
                    active.seek_to(t);
                }
            }
            continue;
        }

        let work_clip = work.filter(|_| !dying).and_then(|w| w.suffixes.iter().find_map(|s| anim.clips.ending(s)).map(|c| (w, c.node, c.duration)));
        if let Some((work, node, duration)) = work_clip {
            if anim.work != Some(node) {
                let clip = |suffixes: &[&str]| suffixes.iter().find_map(|s| anim.clips.ending(s)).map(|c| (c.node, c.duration));
                let (intro, outro) = (clip(work.intro), clip(work.outro));
                anim.outro = outro;
                anim.work = Some(node);
                anim.pose = Some(Pose::Work);
                anim.busy_until = 0.0;
                match intro {
                    Some((intro, length)) => {
                        transitions.play(&mut player, intro, BLEND);
                        anim.work_from = Some(now + length);
                    }
                    None => anim.work_from = Some(now),
                }
            }
            if anim.work_from.is_some_and(|from| now >= from) {
                anim.work_from = None;
                let active = transitions.play(&mut player, node, BLEND);
                if work.looping {
                    active.repeat();
                }
                if let Some(fit) = work.fit.map(|f| f.to_f32()).filter(|f| *f > 0.0 && duration > *f) {
                    active.set_speed((duration / fit).min(4.0));
                }
            }
            continue;
        }
        if anim.work.take().is_some() {
            anim.work_from = None;
            anim.charge = None;
            if let Some((outro, length)) = anim.outro.take().filter(|_| !dying) {
                transitions.play(&mut player, outro, BLEND);
                anim.busy_until = now + length;
                anim.idle_since = now + length;
                continue;
            }
            // Back to the regular poses: forget the work pose so the next one starts fresh.
            anim.pose = None;
        }

        if let Some(sw) = superweapon.filter(|_| !dying)
            && anim.clips.ending("_rdy2").is_some()
        {
            drive_charge(&mut anim, &mut player, &mut transitions, sw, now);
            continue;
        }

        let current_speed = speed.map_or(0.0, |s| s.0.to_f32());
        let max_speed = unit.map_or(0.0, |u| u.speed.to_f32()).max(0.1);
        // Continuous fire keeps the attack clip looping; the burst ends on a cycle boundary after
        // the last shot instead of restarting the clip with every shot.
        if fired_now
            && anim.pose == Some(Pose::Attack)
            && let Some(clip) = anim.clips.pick(ClipRole::Attack, ATTACK_CLIPS)
        {
            let cycle = clip.duration.max(0.1);
            let cycles = ((now - anim.attack_start) / cycle + 0.5).ceil().max(1.0);
            anim.busy_until = anim.attack_start + cycles * cycle;
        }
        // The infantry flow reacts to hits only while standing about (`Bored` → `Hit Reaction`);
        // its full-body reaction gives way to an order to move.
        let reacts = matches!(anim.pose, None | Some(Pose::Idle | Pose::Bored)) && current_speed <= 0.5;
        let wanted = if dying {
            Pose::Death
        } else if fired_now {
            Pose::Attack
        } else if rolling.contains(&root) {
            Pose::Door
        } else if dropped.contains(&root) {
            Pose::Collect
        } else if hits.contains_key(&root) && reacts && anim.clips.by_role.contains_key(&ClipRole::Hit) {
            Pose::Hit
        } else if now < anim.busy_until && !(anim.pose == Some(Pose::Hit) && current_speed > 0.5) {
            anim.pose.unwrap_or(Pose::Idle)
        } else if current_speed > 0.5 {
            Pose::Move
        } else if now - anim.idle_since > BORED_AFTER {
            Pose::Bored
        } else {
            Pose::Idle
        };
        if wanted != Pose::Idle && wanted != Pose::Bored {
            anim.idle_since = now;
        }
        if anim.pose == Some(Pose::Death) || anim.pose == Some(wanted) {
            if wanted == Pose::Move
                && let Some(clip) = anim.clips.pick(ClipRole::Move, MOVE_CLIPS)
                && let Some(active) = player.animation_mut(clip.node)
            {
                active.set_speed(clip.rate * (current_speed / max_speed).clamp(0.3, 1.5));
            }
            continue;
        }
        // (clip, loops, holds the pose for its duration)
        let choice = match wanted {
            // Helicopters have hover and pitch-forward clips in place of idle and move; planes
            // have a flight loop and lower their gear with the landing clip.
            Pose::Idle => anim
                .clips
                .pick(ClipRole::Idle, &["atna", "idl", "atn"])
                .or_else(|| anim.clips.ending("_hvra"))
                .or_else(|| anim.clips.ending("_hvr1"))
                .map(|c| (c, true, false))
                .or_else(|| anim.clips.ending("_land").map(|c| (c, false, false))),
            Pose::Bored => anim.clips.exact(ClipRole::Idle, &["brda"]).map(|c| (c, false, true)),
            Pose::Move => anim
                .clips
                .pick(ClipRole::Move, MOVE_CLIPS)
                .or_else(|| anim.clips.ending("_pchf1"))
                .or_else(|| anim.clips.ending("_flya"))
                .map(|c| (c, true, false)),
            Pose::Attack => anim.clips.pick(ClipRole::Attack, ATTACK_CLIPS).map(|c| (c, true, true)),
            Pose::Death => anim.clips.pick(ClipRole::Death, &["diea", "die"]).map(|c| (c, false, true)),
            Pose::Hit => anim.clips.pick(ClipRole::Hit, &["hita", "hit"]).map(|c| (c, false, true)),
            Pose::Door => anim.clips.named("dooropen").map(|c| (c, false, true)),
            // The collector controller's `BeginTransfer` plays `collect_FAST` (`_CrtB`).
            Pose::Collect => anim.clips.ending("_crtb").or_else(|| anim.clips.ending("_crta")).map(|c| (c, false, true)),
            Pose::Build | Pose::Work => None,
        };
        let Some((node, duration, looping, holds)) = choice.map(|(c, l, h)| (c.node, c.duration, l, h)) else {
            // No clip for this state: keep the current pose; a missing bored clip just resets the timer.
            if wanted == Pose::Bored {
                anim.idle_since = now;
            }
            continue;
        };
        debug!("pose {:?} -> {wanted:?} on {root}", anim.pose);
        let active = transitions.play(&mut player, node, BLEND);
        if looping {
            active.repeat();
        }
        if holds {
            anim.busy_until = now + duration;
            if wanted == Pose::Bored {
                anim.idle_since = now + duration;
            }
        }
        if wanted == Pose::Attack {
            anim.attack_start = now;
        }
        anim.pose = Some(wanted);
    }
}

/// Steps a superweapon rig through its state flow, playing each node's clip.
fn drive_charge(anim: &mut Animator, player: &mut AnimationPlayer, transitions: &mut AnimationTransitions, sw: &Superweapon, now: f32) {
    let (node, ends) = anim.charge.unwrap_or((Charge::CoolDown, now));
    let mut next = node.next(!sw.ready(), sw.ready(), sw.firing(), now >= ends);
    // Nodes without a clip on this rig pass straight through.
    let clip_of = |anim: &Animator, n: Charge| n.clip().0.iter().find_map(|s| anim.clips.ending(s)).map(|c| (c.node, c.duration));
    for _ in 0..7 {
        if clip_of(anim, next).is_some() {
            break;
        }
        next = next.next(!sw.ready(), sw.ready(), sw.firing(), true);
    }
    if anim.charge.is_some_and(|(n, _)| n == next) {
        return;
    }
    let Some((clip, duration)) = clip_of(anim, next) else { return };
    debug!("superweapon {:?} -> {next:?}", anim.charge.map(|c| c.0));
    let active = transitions.play(player, clip, BLEND);
    if next.clip().1 {
        active.repeat();
    }
    anim.charge = Some((next, now + duration));
    anim.pose = None;
}

/// The ANT signal that hides a harvester's crate (`HarvestingSMCData.HideCrate`). It starts set; the
/// pick-up clip clears it partway through (`CrateUpTag`) and the drop-off clip sets it again
/// (`CrateDown`), halfway, when the crate is down on the supply center.
const CRATE_HIDDEN: &str = "Harvester_Crate_InVisible_SIG";

/// A harvester's crate went down at `depot` (the drop-off clip hid it there).
#[derive(Message)]
struct CrateDropped {
    depot: Entity,
}

/// A harvester rig's crate, as last shown, and the tagged clip it was last seen in with the crate's
/// state when that clip started.
#[derive(Component)]
struct Crate {
    joints: Vec<Entity>,
    shown: bool,
    clip: Option<(AnimationNodeIndex, bool)>,
}

/// Whether a harvester shows its crate: inside a clip that tags the crate signal, as the clip has
/// set it so far (from how it was when the clip started); otherwise while it carries a load.
fn crate_shown(load: f32, clip: Option<(&[ClipTag], f32, bool)>) -> bool {
    match clip {
        Some((tags, at, shown_before)) => !signal_at(tags, CRATE_HIDDEN, at, !shown_before),
        None => load > 0.0,
    }
}

/// Shows and hides each harvester's crate (its `Crate*` bones) with its load and its clips' crate
/// signal; when the drop-off clip puts the crate down, the supply center plays its collect clip.
#[allow(clippy::type_complexity)]
fn show_crates(
    mut commands: Commands,
    mut rigs: Query<(Entity, &ChildOf, &Animator, &AnimationPlayer, &Rig, Option<&mut Crate>)>,
    harvesters: Query<&cnc_sim::economy::Harvester>,
    names: Query<&Name>,
    mut dropped: MessageWriter<CrateDropped>,
) {
    for (visual, parent, anim, player, rig, state) in &mut rigs {
        let Ok(harvester) = harvesters.get(parent.parent()) else { continue };
        let Some(mut state) = state else {
            let joints: Vec<Entity> =
                rig.joints.iter().copied().filter(|&j| names.get(j).is_ok_and(|n| n.as_str().to_ascii_lowercase().starts_with("crate"))).collect();
            if !joints.is_empty() {
                commands.entity(visual).insert(Crate { joints, shown: true, clip: None });
            }
            continue;
        };
        let tagged = anim
            .work
            .and_then(|node| anim.clips.by_node(node))
            .filter(|c| c.tags.iter().any(|t| t.signal == CRATE_HIDDEN))
            .map(|c| (c, player.animation(c.node).map_or(0.0, |a| (a.seek_time() / c.duration.max(1e-3)).clamp(0.0, 1.0))));
        state.clip = match (tagged, state.clip) {
            (Some((c, _)), Some((node, before))) if node == c.node => Some((node, before)),
            (Some((c, _)), _) => Some((c.node, state.shown)),
            (None, _) => None,
        };
        let shown = crate_shown(harvester.load.to_f32(), tagged.zip(state.clip).map(|((c, at), (_, before))| (&c.tags[..], at, before)));
        if state.shown
            && !shown
            && tagged.is_some()
            && let cnc_sim::economy::HarvestState::Unloading { depot, .. } = harvester.state
        {
            dropped.write(CrateDropped { depot });
        }
        state.shown = shown;
    }
}

/// Scales each harvester's crate joints to nothing while it is hidden. This runs after the
/// animation is applied: clips key the crate joints' scale (at 1), so a scale set earlier in the
/// frame would be overwritten and the crate drawn whatever it carried.
fn hide_crates(crates: Query<&Crate>, mut transforms: Query<&mut Transform>) {
    for state in &crates {
        for &joint in &state.joints {
            let Ok(mut tf) = transforms.get_mut(joint) else { continue };
            if !state.shown {
                tf.scale = Vec3::ZERO;
            } else if tf.scale == Vec3::ZERO {
                tf.scale = Vec3::ONE;
            }
        }
    }
}

/// Destroyed units can't be selected; their rigs play the death clip while the simulation keeps
/// them (see `cnc_sim::animation::death_ticks`).
pub fn start_death(mut commands: Commands, dying: Query<Entity, (Added<Dying>, With<Selected>)>) {
    for unit in &dying {
        commands.entity(unit).remove::<Selected>();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `EU_Harvester_DrpA`: `CrateDown` sets the hide signal at tick 120 of 240.
    fn drop_off() -> Vec<ClipTag> {
        vec![ClipTag { signal: CRATE_HIDDEN.into(), at: 0.5, value: true }]
    }

    /// `EU_Harvester_PicA`: `CrateUpTag` clears it at tick 119 of 240.
    fn pick_up() -> Vec<ClipTag> {
        vec![ClipTag { signal: CRATE_HIDDEN.into(), at: 119.0 / 240.0, value: false }]
    }

    #[test]
    fn outside_its_clips_the_crate_follows_the_load() {
        assert!(!crate_shown(0.0, None));
        assert!(crate_shown(190.0, None));
    }

    #[test]
    fn the_drop_off_clip_puts_the_crate_down_halfway() {
        let tags = drop_off();
        // Arriving loaded, the crate shows until the clip's tag, though the load is already going.
        assert!(crate_shown(150.0, Some((&tags, 0.0, true))));
        assert!(crate_shown(10.0, Some((&tags, 0.49, true))));
        assert!(!crate_shown(10.0, Some((&tags, 0.5, true))));
        assert!(!crate_shown(0.0, Some((&tags, 1.0, true))));
    }

    #[test]
    fn the_pick_up_clip_lifts_the_crate_just_before_halfway() {
        let tags = pick_up();
        assert!(!crate_shown(20.0, Some((&tags, 0.45, false))));
        assert!(crate_shown(100.0, Some((&tags, 0.5, false))));
    }
}

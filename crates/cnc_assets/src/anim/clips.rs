//! The game's animation clips: loads the ANT package, resolves each clip's channels to skeleton
//! joints and builds Bevy `AnimationClip`s.

use std::collections::HashMap;

use anyhow::{Context, Result, bail};
#[cfg(feature = "render")]
use bevy::animation::{AnimationClip, AnimationTargetId, animated_field, prelude::AnimatableCurve};
#[cfg(feature = "render")]
use bevy::curve::UnevenSampleAutoCurve;
#[cfg(feature = "render")]
use bevy::math::StableInterpolate;
use bevy::math::{Quat, Vec3};
#[cfg(feature = "render")]
use bevy::prelude::{Name, Transform};
use serde::Deserialize;

use super::Skeleton;
use super::codec::{self, Keys, RawAnimation, VbrAnimation};
use super::gd::{self, Package};
use crate::fb::Archive;
use crate::space;

/// The resource holding every unit and building clip.
pub const MASTER_PACKAGE: &str = "_rts/art/animation/masteranimations/s_cnco_common";

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct ClipController {
    /// Layout hierarchy the clip's channel indices address.
    target: u32,
    anim: u32,
    #[serde(rename = "FPS")]
    fps: f32,
    #[serde(rename = "FPSScale")]
    fps_scale: f32,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct ChannelToDof {
    /// 1: one byte per index, 2: big-endian `u16`s.
    storage_type: u32,
    index_data: Vec<u8>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct LayoutHierarchy {
    layout_assets: Vec<u32>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Layout {
    #[serde(rename = "$type")]
    ty: String,
    #[serde(default)]
    slots: Vec<LayoutEntry>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct LayoutEntry {
    /// `<Joint>.q`, `<Joint>.t` or `<Joint>.s`.
    name: String,
}

/// DOFs of a `DeltaTrajLayoutAsset`, which lists no slots of its own.
const DELTA_TRAJECTORY_DOFS: usize = 8;

/// What a clip is for, from the game's naming convention (`<Unit>_<Role><Variant>`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ClipRole {
    Idle,
    Move,
    Attack,
    Hit,
    Death,
    /// A structure rising during construction (`<Structure>Bld_BldA_NN`), or a dozer building.
    Build,
    Other,
}

impl ClipRole {
    pub fn of(clip_name: &str) -> ClipRole {
        let lower = clip_name.to_ascii_lowercase();
        let suffix = lower.rsplit('_').next().unwrap_or("");
        let role = |p: &str| suffix.starts_with(p);
        if lower.contains("bld_blda") || role("bld") || suffix == "buildup" {
            ClipRole::Build
        } else if role("atn") || role("brd") || role("idl") || suffix == "idle" || role("gar") {
            ClipRole::Idle
        } else if role("mov") || role("runfwd") || role("walk") {
            ClipRole::Move
        } else if role("atk") {
            ClipRole::Attack
        } else if role("die") {
            ClipRole::Death
        } else if role("hit") {
            ClipRole::Hit
        } else {
            ClipRole::Other
        }
    }
}

/// Per-joint keyed transform channels, already in Bevy space.
#[derive(Debug, Clone)]
pub enum Track {
    Rotation(Vec<Quat>),
    Translation(Vec<Vec3>),
    Scale(Vec<Vec3>),
}

#[derive(Debug, Clone)]
pub struct ClipData {
    pub name: String,
    pub role: ClipRole,
    /// Seconds; the last key sits at `duration`.
    pub duration: f32,
    /// Time of each key in seconds.
    pub times: Vec<f32>,
    /// (joint name, channel).
    pub tracks: Vec<(String, Track)>,
    /// Additive clips hold offsets from the pose rather than poses.
    pub additive: bool,
    /// The first rotation key of each root-motion joint (`AITrajectory`, ...), which gets no
    /// track: the frame the clip's body joints are keyed in.
    pub root_keys: Vec<(String, Quat)>,
}

pub struct AntLibrary {
    package: Package,
    /// Object index by asset id.
    by_id: HashMap<u32, usize>,
    /// Controller object index by clip name.
    clips: HashMap<String, usize>,
    /// Sequence controller object index by the clip it plays (`SEQ_TRACKP0.EU_Harvester_DrpA`).
    sequences: HashMap<String, usize>,
}

/// A bool signal a clip sets as it plays (a `BoolGameStateTag` on the clip's sequence): the
/// harvester's drop-off clip raises `Harvester_Crate_InVisible_SIG` halfway through.
#[derive(Debug, Clone, PartialEq)]
pub struct ClipTag {
    /// Name of the signal's `BoolAsset`.
    pub signal: String,
    /// Where in the clip, 0..1.
    pub at: f32,
    pub value: bool,
}

/// A signal's value `at` (0..1) into a clip that sets it with `tags`, given its value when the clip
/// started: the last tag at or before that point decides.
pub fn signal_at(tags: &[ClipTag], signal: &str, at: f32, before: bool) -> bool {
    tags.iter().filter(|t| t.signal == signal && t.at <= at).max_by(|a, b| a.at.total_cmp(&b.at)).map_or(before, |t| t.value)
}

/// Joints whose motion is root motion; the game moves units itself.
fn is_root_motion(joint: &str) -> bool {
    matches!(joint.to_ascii_lowercase().as_str(), "aitrajectory" | "trajectory" | "trajectoryend" | "reference")
}

fn to_bevy_rotation(q: [f32; 4]) -> Quat {
    space::quat(Quat::from_array(q)).normalize()
}

fn to_bevy_vector(v: [f32; 3]) -> Vec3 {
    space::array(v)
}

impl AntLibrary {
    pub fn load(archive: &Archive) -> Result<AntLibrary> {
        let (_, data) = archive.read_res(MASTER_PACKAGE)?;
        AntLibrary::from_package(Package::parse(data)?)
    }

    pub fn from_package(package: Package) -> Result<AntLibrary> {
        #[derive(Deserialize)]
        struct Header {
            #[serde(rename = "__guid")]
            id: u32,
            #[serde(rename = "__name", default)]
            name: String,
        }
        let mut by_id = HashMap::new();
        let mut clips = HashMap::new();
        let mut sequences = HashMap::new();
        for i in 0..package.object_count() {
            let Some(ty) = package.type_name(i) else { continue };
            let is_clip = ty == "ClipControllerAsset";
            let is_sequence = ty == "ActorControllerAsset";
            // A few objects (input and scene-op wiring) use types the reflection table lacks.
            let Ok(header) = package.object(i).and_then(|v| gd::from_value::<Header>(&v)) else { continue };
            by_id.insert(header.id, i);
            if is_clip {
                clips.insert(header.name, i);
            } else if is_sequence && let Some((_, clip)) = header.name.split_once('.') {
                sequences.insert(clip.to_owned(), i);
            }
        }
        Ok(AntLibrary { package, by_id, clips, sequences })
    }

    /// The bool signals `clip`'s sequence sets as it plays, in clip order.
    pub fn clip_tags(&self, clip: &str) -> Vec<ClipTag> {
        let id = |v: Option<&gd::Value>| match v {
            Some(gd::Value::Id(i)) => Some(*i),
            _ => None,
        };
        let ids = |v: Option<&gd::Value>| match v {
            Some(gd::Value::Array(items)) => items.iter().filter_map(|i| id(Some(i))).collect(),
            _ => Vec::new(),
        };
        let float = |v: Option<&gd::Value>| match v {
            Some(gd::Value::Float(f)) => Some(*f),
            Some(gd::Value::Int(i)) => Some(*i as f32),
            _ => None,
        };
        let Some(sequence) = self.sequences.get(clip).and_then(|&i| self.package.object(i).ok()) else { return Vec::new() };
        // The sequence's length and the tags' times are both in its ticks.
        let Some(length) = float(sequence.field("Length")).filter(|l| *l > 0.0) else { return Vec::new() };
        let Some(set) = id(sequence.field("TagCollectionSet")).and_then(|s| self.object(s)) else { return Vec::new() };
        let mut tags: Vec<ClipTag> = ids(set.field("TagCollectionKeys"))
            .into_iter()
            .filter_map(|c| self.object(c))
            .flat_map(|collection| ids(collection.field("TagKeys")))
            .filter_map(|t| self.object(t))
            .filter(|t| t.type_name() == Some("BoolGameStateTag"))
            .filter_map(|t| {
                let signal = match self.object(id(t.field("ValueAsset"))?)?.field("__name") {
                    Some(gd::Value::String(s)) => s.clone(),
                    _ => return None,
                };
                let value = matches!(t.field("Value"), Some(gd::Value::Bool(true)));
                Some(ClipTag { signal, at: (float(t.field("Time"))? / length).clamp(0.0, 1.0), value })
            })
            .collect();
        tags.sort_by(|a, b| a.at.total_cmp(&b.at));
        tags
    }

    /// The `Scale` the clip's sequence plays it at (`SequenceAnimation.Scale`), if a sequence
    /// plays it: clip ticks per sequence tick.
    pub fn sequence_scale(&self, clip: &str) -> Option<f32> {
        let sequence = self.package.object(*self.sequences.get(clip)?).ok()?;
        let first = |v: Option<&gd::Value>| match v {
            Some(gd::Value::Array(items)) => items.first().cloned(),
            _ => None,
        };
        let animation = first(first(sequence.field("Tracks")).as_ref().and_then(|t| t.field("Anims")))?;
        match animation.field("Scale") {
            Some(gd::Value::Float(s)) if *s > 0.0 => Some(*s),
            _ => None,
        }
    }

    pub fn clip_names(&self) -> impl Iterator<Item = &str> {
        self.clips.keys().map(String::as_str)
    }

    /// Clips named `<unit>_...` (and `<unit>Bld_...` construction clips) for a unit or structure,
    /// given its art path (`.../gu_mediumcannontank/gu_mediumcannontank`).
    pub fn clips_for_unit(&self, art_path: &str) -> Vec<&str> {
        let unit = art_path.rsplit('/').next().unwrap_or(art_path).to_ascii_lowercase();
        let (own, build) = (format!("{unit}_"), format!("{unit}bld_"));
        let mut names: Vec<&str> = self
            .clips
            .keys()
            .filter(|n| {
                let n = n.to_ascii_lowercase();
                n.starts_with(&own) || n.starts_with(&build)
            })
            .map(String::as_str)
            .collect();
        names.sort_unstable();
        names
    }

    /// A unit's clips: those filed under its rig's name and, given its `(actor, root controller)`,
    /// those its actor plays (see [`AntLibrary::actor_clips`]), which say better what a clip is for.
    pub fn unit_clips(&self, rig: &str, actor: Option<(u32, u32)>) -> Vec<ActorClip> {
        let own =
            self.clips_for_unit(rig).into_iter().map(|name| ActorClip { name: name.to_owned(), state: None, role: ClipRole::of(name), rate: 1.0 });
        let played = actor
            .map(|(actor, root)| self.actor_clips(actor, root).map_err(|e| bevy::log::warn!("actor {actor}: {e:#}")).unwrap_or_default())
            .unwrap_or_default();
        let mut clips: Vec<ActorClip> = own.filter(|c| !played.iter().any(|p| p.name == c.name)).collect();
        clips.extend(played);
        clips
    }

    fn read<T: serde::de::DeserializeOwned>(&self, id: u32) -> Result<T> {
        let i = *self.by_id.get(&id).with_context(|| format!("ANT asset {id} not found"))?;
        gd::from_value(&self.package.object(i)?)
    }

    /// Slot names the hierarchy's DOF indices address, in order.
    fn slots(&self, hierarchy: u32) -> Result<Vec<Option<String>>> {
        let h: LayoutHierarchy = self.read(hierarchy)?;
        let mut slots = Vec::new();
        for id in h.layout_assets {
            let layout: Layout = self.read(id)?;
            if layout.ty == "DeltaTrajLayoutAsset" {
                slots.extend(std::iter::repeat_n(None, DELTA_TRAJECTORY_DOFS));
            } else {
                slots.extend(layout.slots.into_iter().map(|s| Some(s.name)));
            }
        }
        Ok(slots)
    }

    pub fn decode(&self, clip: &str) -> Result<ClipData> {
        let &i = self.clips.get(clip).with_context(|| format!("no clip {clip}"))?;
        let controller: ClipController = gd::from_value(&self.package.object(i)?)?;
        let anim_index = *self.by_id.get(&controller.anim).context("clip animation missing")?;
        let anim_value = self.package.object(anim_index)?;
        let (keys, channel_to_dof) = match anim_value.type_name() {
            Some("VbrAnimationAsset") => {
                let a: VbrAnimation = gd::from_value(&anim_value)?;
                (codec::decode_vbr(&a)?, a.channel_to_dof)
            }
            Some("RawAnimationAsset") => {
                let a: RawAnimation = gd::from_value(&anim_value)?;
                (codec::decode_raw(&a)?, a.channel_to_dof)
            }
            other => bail!("{clip}: unsupported animation codec {other:?}"),
        };
        let map: ChannelToDof = self.read(channel_to_dof)?;
        let indices: Vec<usize> = match map.storage_type {
            2 => map.index_data.chunks_exact(2).map(|c| u16::from_be_bytes([c[0], c[1]]) as usize).collect(),
            _ => map.index_data.iter().map(|&b| b as usize).collect(),
        };
        let slots = self.slots(controller.target)?;
        let rate = (controller.fps * controller.fps_scale).max(1.0);
        Ok(build_clip(clip, &keys, &indices, &slots, rate))
    }

    fn object(&self, id: u32) -> Option<gd::Value> {
        self.package.object(*self.by_id.get(&id)?).ok()
    }

    /// The proxy bank an actor's config chain puts behind each bank pointer: proxy controller →
    /// the controller it stands for. A config overrides the pointers its parents set, and a bank
    /// the entries of its parent bank.
    fn proxy_bank(&self, actor: u32) -> Result<HashMap<u32, (u32, u32)>> {
        #[derive(Deserialize)]
        #[serde(rename_all = "PascalCase")]
        struct Actor {
            config_asset: u32,
        }
        #[derive(Deserialize)]
        #[serde(rename_all = "PascalCase")]
        struct Config {
            parent: u32,
            /// Bank pointers the config overrides, each with the pointer it puts in its place.
            override_game_state_target: Vec<u32>,
            override_game_state_data: Vec<u32>,
        }
        #[derive(Deserialize)]
        #[serde(rename_all = "PascalCase")]
        struct BankPointer {
            subject_bank_asset: u32,
        }
        #[derive(Deserialize)]
        #[serde(rename_all = "PascalCase")]
        struct Bank {
            asset_list_items: Vec<u32>,
            parent_proxy_bank_asset: u32,
        }
        #[derive(Deserialize)]
        #[serde(rename_all = "PascalCase")]
        struct Pair {
            subject_controller: u32,
            proxy_controller: u32,
        }
        let actor: Actor = self.read(actor).context("actor")?;
        // (bank pointer, proxy) → subject; the nearest config and bank win.
        let mut entries: HashMap<u32, (u32, u32)> = HashMap::new();
        let mut config = actor.config_asset;
        while config != 0 {
            let c: Config = self.read(config)?;
            for (&target, &data) in c.override_game_state_target.iter().zip(&c.override_game_state_data) {
                // Configs override other game state too (`ScaleEnable` flags).
                let Some(pointer) = self.object(data).filter(|v| v.type_name() == Some("BankPointerAsset")) else { continue };
                let mut bank = gd::from_value::<BankPointer>(&pointer)?.subject_bank_asset;
                while bank != 0 {
                    let b: Bank = self.read(bank)?;
                    for item in b.asset_list_items {
                        let pair: Pair = self.read(item)?;
                        entries.entry(pair.proxy_controller).or_insert((target, pair.subject_controller));
                    }
                    bank = b.parent_proxy_bank_asset;
                }
            }
            config = c.parent;
        }
        Ok(entries)
    }

    /// The clips a unit bound to `actor` plays under the state flow `root`, and what each is for.
    /// The flow (shared by every unit of a kind) plays some sequences itself (`Hit Reaction`,
    /// `Garrison`) and leaves the rest to proxy controllers (`Infantry_locomotion_PC`), which the
    /// actor's proxy bank fills with the unit's own controllers, often shared sets such as
    /// `RifleShared_RunFwd`. Clips come back once each, in the order the flow reaches them.
    pub fn actor_clips(&self, actor: u32, root: u32) -> Result<Vec<ActorClip>> {
        #[derive(Deserialize)]
        #[serde(rename_all = "PascalCase")]
        struct Proxy {
            bank_pointer_asset: u32,
            default_controller_asset: u32,
        }
        #[derive(Deserialize, Clone, Copy)]
        #[serde(rename_all = "PascalCase")]
        struct MoveItem {
            item_speed: f32,
            item_achieved_angle: f32,
            velocity: f32,
        }
        let bank = self.proxy_bank(actor)?;
        // Each clip, and whether its role came from its state.
        let mut found: Vec<(ActorClip, bool)> = Vec::new();
        let mut seen = std::collections::HashSet::new();
        // (controller, state it plays under, locomotion item it is part of)
        let mut stack: Vec<(u32, Option<String>, Option<MoveItem>)> = vec![(root, None, None)];
        while let Some((id, state, item)) = stack.pop() {
            if id == 0 || !seen.insert((id, state.clone(), item.map(|i| i.item_achieved_angle.to_bits()))) {
                continue;
            }
            let Some(value) = self.object(id) else { continue };
            let name = || match value.field("__name") {
                Some(gd::Value::String(s)) => s.clone(),
                _ => String::new(),
            };
            let mut next = |children: Vec<u32>, state: Option<String>, item: Option<MoveItem>| {
                // Reversed so the stack pops them in the data's order.
                stack.extend(children.into_iter().rev().map(|c| (c, state.clone(), item)));
            };
            match value.type_name() {
                Some("ClipControllerAsset") => {
                    let name = name();
                    let by_state = state_role(state.as_deref(), item.map(|i| (i.item_achieved_angle, i.velocity)));
                    let clip =
                        ActorClip { role: by_state.unwrap_or_else(|| ClipRole::of(&name)), rate: item.map_or(1.0, |i| i.item_speed), name, state };
                    match found.iter_mut().find(|(c, _)| c.name == clip.name) {
                        // A state that says what the clip is for wins over one that doesn't.
                        Some(entry) if !entry.1 && by_state.is_some() => *entry = (clip, true),
                        Some(_) => {}
                        None => found.push((clip, by_state.is_some())),
                    }
                }
                Some("ProxyControllerAsset") => {
                    let proxy: Proxy = gd::from_value(&value)?;
                    let subject = bank.get(&id).filter(|(pointer, _)| *pointer == proxy.bank_pointer_asset).map(|(_, s)| *s);
                    next(vec![subject.unwrap_or(proxy.default_controller_asset)], Some(name()), None);
                }
                // Other units' banks are not this one's business.
                Some("ProxyBankAsset" | "BankPointerAsset") => {}
                Some("StateFlowNodeControllerAsset") => next(references(&value), Some(name()), item),
                Some("StreetMoveGroupItemControllerAsset") => next(references(&value), state, Some(gd::from_value(&value)?)),
                _ => next(references(&value), state, item),
            }
        }
        Ok(found.into_iter().map(|(c, _)| c).collect())
    }
}

/// A clip as a unit's animation actor plays it.
#[derive(Debug, Clone, PartialEq)]
pub struct ActorClip {
    pub name: String,
    /// The proxy (`Infantry_locomotion_PC`), else the state-flow node (`Hit Reaction`), it plays under.
    pub state: Option<String>,
    /// From the state where that says, else from the clip's name.
    pub role: ClipRole,
    /// Playback speed the locomotion plays it at, at full speed (`ItemSpeed`); 1 elsewhere.
    pub rate: f32,
}

/// What a state plays its clips for. Locomotion blends forward strides with running on the spot
/// and diagonal strides (`(achieved angle, velocity)` of the stride a clip is part of); only the
/// forward ones move a unit straight ahead.
fn state_role(state: Option<&str>, stride: Option<(f32, f32)>) -> Option<ClipRole> {
    let state = state?.to_ascii_lowercase();
    let has = |s: &str| state.contains(s);
    Some(if has("death") {
        ClipRole::Death
    } else if has("entrench") || has("garrison") {
        ClipRole::Other
    } else if has("locomotion") {
        match stride {
            Some((angle, velocity)) if angle.abs() > 0.1 || velocity <= 0.0 => ClipRole::Other,
            _ => ClipRole::Move,
        }
    } else if has("attack") {
        ClipRole::Attack
    } else if has("attention") || has("bored") {
        ClipRole::Idle
    } else if has("hit") {
        ClipRole::Hit
    } else {
        return None;
    })
}

/// Every asset id a value refers to, in field order.
fn references(value: &gd::Value) -> Vec<u32> {
    fn walk(v: &gd::Value, out: &mut Vec<u32>) {
        match v {
            gd::Value::Id(id) if *id != 0 => out.push(*id),
            gd::Value::Struct { fields, .. } => fields.iter().filter(|(n, _)| n != "__guid").for_each(|(_, f)| walk(f, out)),
            gd::Value::Array(a) => a.iter().for_each(|x| walk(x, out)),
            _ => {}
        }
    }
    let mut out = Vec::new();
    walk(value, &mut out);
    out
}

fn build_clip(name: &str, keys: &Keys, indices: &[usize], slots: &[Option<String>], rate: f32) -> ClipData {
    let slot = |channel: usize| indices.get(channel).and_then(|&i| slots.get(i)).and_then(|s| s.as_deref());
    // `Joint.q` → ("Joint", "q"); set-qualified names keep only the joint.
    let split = |s: &str| -> Option<(String, String)> {
        let (dof, kind) = s.rsplit_once('.')?;
        Some((dof.rsplit('.').next().unwrap_or(dof).to_owned(), kind.to_owned()))
    };
    let mut tracks = Vec::new();
    let mut root_keys = Vec::new();
    let nq = keys.rotations.len();
    for (c, values) in keys.rotations.iter().enumerate() {
        let Some((joint, kind)) = slot(c).and_then(split) else { continue };
        if kind != "q" {
            continue;
        }
        if is_root_motion(&joint) {
            if let Some(&first) = values.first() {
                root_keys.push((joint, to_bevy_rotation(first)));
            }
        } else {
            // Keep consecutive keys in the same hemisphere so interpolation takes the short way.
            let mut out: Vec<Quat> = Vec::with_capacity(values.len());
            for &v in values {
                let mut q = to_bevy_rotation(v);
                if out.last().is_some_and(|p: &Quat| p.dot(q) < 0.0) {
                    q = -q;
                }
                out.push(q);
            }
            tracks.push((joint, Track::Rotation(out)));
        }
    }
    for (c, values) in keys.vectors.iter().enumerate() {
        if let Some((joint, kind)) = slot(nq + c).and_then(split)
            && !is_root_motion(&joint)
        {
            match kind.as_str() {
                "t" => tracks.push((joint, Track::Translation(values.iter().map(|&v| to_bevy_vector(v)).collect()))),
                "s" => tracks.push((joint, Track::Scale(values.iter().map(|&v| Vec3::from(v)).collect()))),
                _ => {}
            }
        }
    }
    let times: Vec<f32> = keys.frames.iter().map(|&f| f as f32 / rate).collect();
    let duration = (keys.frame_count.saturating_sub(1)) as f32 / rate;
    ClipData { name: name.to_owned(), role: ClipRole::of(name), duration, times, tracks, additive: keys.additive, root_keys }
}

impl ClipData {
    /// The clip's tracks with each top-level body joint (`Chassis`, `Hips`: directly under the
    /// root-motion joints) facing the way the unit does. Root motion gets no tracks, the game
    /// moves units itself, but body joints are keyed in the frame the root-motion joints hold at
    /// the clip's start, which is often a quarter turn about Y from their bind pose: the body
    /// takes that frame over (`B⁻¹·C` on its keys, `B` the bind rotation of its root-motion
    /// parents and `C` theirs at the first key). Some vehicle clips are keyed a whole number of
    /// quarter turns from the bind pose besides (the root frame doesn't cancel them, or the
    /// clip has no root keys); where the body's first key is then such a turn of its bind pose,
    /// that turn is undone too.
    pub fn facing_corrected(&self, skeleton: &Skeleton) -> Vec<(String, Track)> {
        let turn = |joint: &str| -> Option<Quat> {
            let bone = skeleton.bone(joint)?;
            if is_root_motion(joint) {
                return None;
            }
            let (mut bind, mut keyed) = (Quat::IDENTITY, Quat::IDENTITY);
            let mut parent = skeleton.parents[bone];
            while let Some(p) = parent {
                let name = &skeleton.names[p];
                if !is_root_motion(name) {
                    return None;
                }
                let local = skeleton.local[p].rotation;
                let key = self.root_keys.iter().find(|(j, _)| j.eq_ignore_ascii_case(name)).map_or(local, |(_, q)| *q);
                bind = local * bind;
                keyed = key * keyed;
                parent = skeleton.parents[p];
            }
            let mut turn = (bind.inverse() * keyed).normalize();
            let first = self.tracks.iter().find_map(|(j, t)| match t {
                Track::Rotation(v) if j == joint => v.first().copied(),
                _ => None,
            });
            if let Some(first) = first {
                // Its twist about Y; pitch and roll (a landing plane's) are the clip's own.
                let residual = (skeleton.local[bone].rotation * (turn * first).inverse()).normalize();
                let yaw = 2.0 * residual.y.atan2(residual.w);
                let quarter = std::f32::consts::FRAC_PI_2;
                let snapped = (yaw / quarter).round() * quarter;
                if (yaw - snapped).abs() < 0.2 {
                    turn = (Quat::from_rotation_y(snapped) * turn).normalize();
                }
            }
            (turn.angle_between(Quat::IDENTITY) > 1e-3).then_some(turn)
        };
        self.tracks
            .iter()
            .map(|(joint, track)| {
                let track = match (turn(joint), track) {
                    (Some(q), Track::Rotation(v)) => Track::Rotation(v.iter().map(|r| (q * *r).normalize()).collect()),
                    (Some(q), Track::Translation(v)) => Track::Translation(v.iter().map(|t| q * *t).collect()),
                    (_, t) => t.clone(),
                };
                (joint.clone(), track)
            })
            .collect()
    }

    /// A Bevy clip animating the joints spawned by [`Skeleton::spawn_joints`] (see
    /// [`Skeleton::attach_animation`]). Tracks for joints the skeleton lacks are dropped.
    #[cfg(feature = "render")]
    pub fn to_bevy(&self, skeleton: &Skeleton) -> AnimationClip {
        let mut clip = AnimationClip::default();
        for (joint, track) in &self.facing_corrected(skeleton) {
            let Some(bone) = skeleton.bone(joint) else { continue };
            let target = skeleton.target_id(bone);
            match track {
                Track::Rotation(v) => {
                    add_curve(&mut clip, target, &self.times, v, self.duration, |c| AnimatableCurve::new(animated_field!(Transform::rotation), c))
                }
                Track::Translation(v) => {
                    add_curve(&mut clip, target, &self.times, v, self.duration, |c| AnimatableCurve::new(animated_field!(Transform::translation), c))
                }
                Track::Scale(v) => {
                    add_curve(&mut clip, target, &self.times, v, self.duration, |c| AnimatableCurve::new(animated_field!(Transform::scale), c))
                }
            }
        }
        clip.set_duration(self.duration);
        clip
    }
}

#[cfg(feature = "render")]
impl ClipData {
    /// For additive clips: the offsets from the bind pose, for a Bevy additive blend node.
    /// The game stores additive keys as bind pose plus offset; scale tracks are dropped. Bevy
    /// applies an additive rotation on the parent side (`delta * base`), so the offset is taken
    /// there too, which reproduces the authored key exactly when the base pose is the bind pose.
    pub fn to_bevy_additive(&self, skeleton: &Skeleton) -> AnimationClip {
        let mut clip = AnimationClip::default();
        for (joint, track) in &self.facing_corrected(skeleton) {
            let Some(bone) = skeleton.bone(joint) else { continue };
            let target = skeleton.target_id(bone);
            let bind = skeleton.local[bone];
            match track {
                Track::Rotation(v) => {
                    let delta: Vec<Quat> = v.iter().map(|q| (*q * bind.rotation.inverse()).normalize()).collect();
                    add_curve(&mut clip, target, &self.times, &delta, self.duration, |c| {
                        AnimatableCurve::new(animated_field!(Transform::rotation), c)
                    });
                }
                Track::Translation(v) => {
                    let delta: Vec<Vec3> = v.iter().map(|t| *t - bind.translation).collect();
                    add_curve(&mut clip, target, &self.times, &delta, self.duration, |c| {
                        AnimatableCurve::new(animated_field!(Transform::translation), c)
                    });
                }
                Track::Scale(_) => {}
            }
        }
        clip.set_duration(self.duration);
        clip
    }
}

/// Adds keyed samples as an uneven curve; a single key is held for the whole clip.
#[cfg(feature = "render")]
fn add_curve<T, C>(
    clip: &mut AnimationClip,
    target: AnimationTargetId,
    times: &[f32],
    values: &[T],
    duration: f32,
    wrap: impl Fn(UnevenSampleAutoCurve<T>) -> C,
) where
    T: StableInterpolate,
    C: bevy::animation::animation_curves::AnimationCurve,
{
    let samples: Vec<(f32, T)> = if times.len() >= 2 {
        times.iter().copied().zip(values.iter().cloned()).collect()
    } else {
        vec![(0.0, values[0].clone()), (duration.max(1e-3), values[0].clone())]
    };
    match UnevenSampleAutoCurve::new(samples) {
        Ok(curve) => clip.add_curve_to_target(target, wrap(curve)),
        Err(e) => bevy::log::warn!("skipping animation track: {e:?}"),
    }
}

/// Clip name → decoded clip for every clip of a unit (art path as in the catalog).
pub fn clips_for(library: &AntLibrary, art_path: &str) -> Vec<ClipData> {
    library
        .clips_for_unit(art_path)
        .into_iter()
        .filter_map(|name| library.decode(name).map_err(|e| bevy::log::warn!("clip {name}: {e:#}")).ok())
        .collect()
}

impl Skeleton {
    /// The first top-level body joint (`Chassis` on vehicles): directly under the root or the
    /// trajectory joints, and not root motion itself. It carries the whole body.
    pub fn body_bone(&self) -> Option<usize> {
        (0..self.names.len()).find(|&b| !is_root_motion(&self.names[b]) && self.parents[b].is_none_or(|p| is_root_motion(&self.names[p])))
    }

    /// Animation target of a joint: the path of joint names from the skeleton root.
    #[cfg(feature = "render")]
    pub fn target_id(&self, bone: usize) -> AnimationTargetId {
        let mut path = vec![bone];
        while let Some(p) = self.parents[*path.last().unwrap()] {
            path.push(p);
        }
        let names: Vec<Name> = path.iter().rev().map(|&i| Name::new(self.names[i].clone())).collect();
        AnimationTargetId::from_names(names.iter())
    }

    /// Makes the joints from [`Skeleton::spawn_joints`] animatable by `player`
    /// (an entity with an `AnimationPlayer`).
    #[cfg(feature = "render")]
    pub fn attach_animation(&self, commands: &mut bevy::ecs::system::Commands, joints: &[bevy::prelude::Entity], player: bevy::prelude::Entity) {
        for (i, &joint) in joints.iter().enumerate() {
            commands.entity(joint).insert((self.target_id(i), bevy::animation::AnimatedBy(player)));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CRATE: &str = "Harvester_Crate_InVisible_SIG";

    #[test]
    fn a_clip_signal_holds_its_start_value_until_its_tag() {
        // EU_Harvester_DrpA (240 ticks) hides the crate at tick 120 (`CrateDown`).
        let drop = [ClipTag { signal: CRATE.into(), at: 120.0 / 240.0, value: true }];
        assert!(!signal_at(&drop, CRATE, 0.0, false));
        assert!(!signal_at(&drop, CRATE, 0.49, false));
        assert!(signal_at(&drop, CRATE, 0.5, false));
        assert!(signal_at(&drop, CRATE, 1.0, false));
        // Other signals pass through.
        assert!(!signal_at(&drop, "Other_SIG", 1.0, false));
    }

    #[test]
    fn the_latest_tag_before_the_point_wins() {
        // EU_Harvester_PicA shows the crate at tick 119 (`CrateUpTag`); a later tag, in any order,
        // overrides it.
        let tags = [ClipTag { signal: CRATE.into(), at: 0.8, value: true }, ClipTag { signal: CRATE.into(), at: 119.0 / 240.0, value: false }];
        assert!(signal_at(&tags, CRATE, 0.4, true));
        assert!(!signal_at(&tags, CRATE, 0.6, true));
        assert!(signal_at(&tags, CRATE, 0.9, true));
    }

    /// `Reference` → `AITrajectory` → `body`, bind pose `body_bind`.
    fn skeleton(body: &str, body_bind: Quat) -> Skeleton {
        let at = |rotation: Quat| Transform::from_rotation(rotation);
        Skeleton {
            names: vec!["Reference".into(), "AITrajectory".into(), body.into()],
            parents: vec![None, Some(0), Some(1)],
            local: vec![at(Quat::IDENTITY), at(Quat::IDENTITY), at(body_bind)],
            model: vec![bevy::math::Mat4::IDENTITY; 3],
        }
    }

    fn clip(body: &str, keys: Vec<Quat>, root: Option<Quat>) -> ClipData {
        ClipData {
            name: "Test_MovA".into(),
            role: ClipRole::Move,
            duration: 1.0,
            times: (0..keys.len()).map(|i| i as f32).collect(),
            tracks: vec![(body.into(), Track::Rotation(keys)), (body.into(), Track::Translation(vec![Vec3::X]))],
            additive: false,
            root_keys: root.map(|q| ("AITrajectory".to_owned(), q)).into_iter().collect(),
        }
    }

    fn rotations(tracks: &[(String, Track)]) -> &[Quat] {
        tracks.iter().find_map(|(_, t)| if let Track::Rotation(v) = t { Some(v.as_slice()) } else { None }).unwrap()
    }

    fn translations(tracks: &[(String, Track)]) -> &[Vec3] {
        tracks.iter().find_map(|(_, t)| if let Track::Translation(v) = t { Some(v.as_slice()) } else { None }).unwrap()
    }

    #[test]
    fn a_body_takes_over_the_turned_root_frame() {
        // A soldier's hips (bind pose not a yaw) keyed under an `AITrajectory` a quarter turn
        // off its bind pose, in a stance turned 26 degrees from the bind pose, leaning and
        // swaying; the root turn is what puts the body back the way the unit faces.
        let bind = Quat::from_euler(bevy::math::EulerRot::XYZ, 1.2, -0.4, 1.4);
        let root = Quat::from_rotation_y(-std::f32::consts::FRAC_PI_2);
        let stance = Quat::from_rotation_y(0.45) * bind;
        let pose = [stance * Quat::from_rotation_x(0.3), stance * Quat::from_rotation_z(0.2)];
        let keys = pose.iter().map(|p| root.inverse() * *p).collect();
        let corrected = clip("Hips", keys, Some(root)).facing_corrected(&skeleton("Hips", bind));
        for (got, want) in rotations(&corrected).iter().zip(pose) {
            assert!(got.angle_between(want) < 1e-4, "{got} vs {want}");
        }
        assert!(translations(&corrected)[0].abs_diff_eq(root * Vec3::X, 1e-5));
    }

    #[test]
    fn a_chassis_keyed_a_quarter_turn_off_is_turned_back() {
        // No root keys, the chassis keyed a quarter turn from its bind pose and pitched a little.
        let pitch = Quat::from_rotation_x(0.05);
        let keys = vec![Quat::from_rotation_y(std::f32::consts::FRAC_PI_2) * pitch];
        let corrected = clip("Chassis", keys, None).facing_corrected(&skeleton("Chassis", Quat::IDENTITY));
        assert!(rotations(&corrected)[0].angle_between(pitch) < 1e-4, "{}", rotations(&corrected)[0]);
    }

    #[test]
    fn states_say_what_their_clips_are_for() {
        let quarter = std::f32::consts::FRAC_PI_4;
        // A locomotion's forward strides move a unit; its run on the spot and diagonals don't.
        assert_eq!(state_role(Some("Infantry_locomotion_PC"), Some((0.0, 0.08))), Some(ClipRole::Move));
        assert_eq!(state_role(Some("Infantry_locomotion_PC"), None), Some(ClipRole::Move));
        assert_eq!(state_role(Some("Infantry_locomotion_PC"), Some((0.0, 0.0))), Some(ClipRole::Other));
        assert_eq!(state_role(Some("Infantry_locomotion_PC"), Some((-quarter, 0.08))), Some(ClipRole::Other));
        // Dying on the run is still dying.
        assert_eq!(state_role(Some("Infantry_DeathLocomotion_PC"), None), Some(ClipRole::Death));
        assert_eq!(state_role(Some("Attack_PC"), None), Some(ClipRole::Attack));
        // Firing from a trench is the trench's, not the standing attack.
        assert_eq!(state_role(Some("Infantry_Entrenched_Attack_PC"), None), Some(ClipRole::Other));
        assert_eq!(state_role(Some("Garrison"), None), Some(ClipRole::Other));
        assert_eq!(state_role(Some("Infantry_Attention_PC"), None), Some(ClipRole::Idle));
        assert_eq!(state_role(Some("Infantry_BoredIdle_PC"), None), Some(ClipRole::Idle));
        assert_eq!(state_role(Some("Hit Reaction"), None), Some(ClipRole::Hit));
        // States that don't say leave it to the clip's name.
        assert_eq!(state_role(Some("Infantry_Cheer_PC"), None), None);
        assert_eq!(state_role(None, None), None);
    }

    #[test]
    fn a_chassis_in_its_bind_pose_stays() {
        let keys = vec![Quat::from_rotation_x(0.05)];
        let corrected = clip("Chassis", keys.clone(), None).facing_corrected(&skeleton("Chassis", Quat::IDENTITY));
        assert_eq!(rotations(&corrected), keys.as_slice());
        assert_eq!(translations(&corrected), [Vec3::X]);
    }
}

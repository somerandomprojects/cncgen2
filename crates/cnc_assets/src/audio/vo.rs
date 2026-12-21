//! Voice-over logic (`VoiceOverLogicAsset`): events, the conversations they can start, and the
//! dialog lines (waves) and patches those play.
//!
//! A logic asset holds flows; each flow's root `VoiceOverEventNode` names a `VoiceOverEvent` and
//! relates to `VoiceOverConversationNode`s. A conversation has a priority, a probability, an
//! optional repeat interval (an interval node whose threshold is a global constant in the VO
//! system asset, in seconds) and dialog tracks: each track plays one of its clip's takes (waves)
//! through a dialog sampler patch and belongs to a queue group with limited polyphony.
//! Blueprints point at events directly (`VoiceOverEventEntityData.VoEvent`), so lookups go by the
//! event's instance GUID; scripted callers (intel announcements) look events up by name.

use std::collections::HashMap;

use anyhow::{Context, Result};
use serde::Deserialize;

use crate::blueprint::NameIndex;
use crate::ebx::{Ebx, Ref, from_instance};
use crate::fb::{Archive, Guid};

#[derive(Debug, Clone)]
pub struct Conversation {
    pub priority: i64,
    /// Chance to play when chosen, 0–1.
    pub probability: f32,
    /// Minimum seconds between plays.
    pub interval: f32,
    /// Has conditions on game state this runtime doesn't evaluate.
    pub conditional: bool,
    /// `VoiceOverConversationQueueGroup` instance.
    pub queue: Option<Guid>,
    /// Alternative takes (`SoundWaveAsset` names) of the first line.
    pub takes: Vec<String>,
    /// Dialog sampler patch the line plays through.
    pub patch: Option<String>,
}

#[derive(Debug, Clone)]
pub struct VoEvent {
    /// Logic asset short name, e.g. `eu_unit_responses`.
    pub logic: String,
    pub name: String,
    /// Indices into [`VoBank::conversations`].
    pub conversations: Vec<usize>,
}

#[derive(Debug, Clone)]
pub struct Queue {
    pub name: String,
    pub polyphony: usize,
}

#[derive(Default)]
pub struct VoBank {
    pub events: Vec<VoEvent>,
    pub conversations: Vec<Conversation>,
    pub queues: HashMap<Guid, Queue>,
    by_guid: HashMap<Guid, usize>,
    by_name: HashMap<(String, String), usize>,
}

impl VoBank {
    pub fn by_guid(&self, event: &Guid) -> Option<&VoEvent> {
        self.by_guid.get(event).map(|&i| &self.events[i])
    }

    pub fn index_of(&self, event: &Guid) -> Option<usize> {
        self.by_guid.get(event).copied()
    }

    /// Index of event `name` in logic asset `logic` (case-insensitive).
    pub fn index_by_name(&self, logic: &str, name: &str) -> Option<usize> {
        self.by_name.get(&(logic.to_lowercase(), name.to_lowercase())).copied()
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct RawEventNode {
    event: Ref,
    #[serde(default)]
    relationship: Vec<Ref>,
    #[serde(default)]
    interval: Ref,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct RawEvent {
    name: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct RawConversationNode {
    probability: f32,
    #[serde(default)]
    interval: Ref,
    #[serde(default)]
    condition: Vec<Ref>,
    conversation: RawConversationInfo,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct RawConversationInfo {
    groups: Vec<Ref>,
    tracks: Vec<Ref>,
    priority: i64,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct RawTrack {
    queue_group: Ref,
    clips: Vec<Ref>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct RawClip {
    takes: Vec<RawTake>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct RawTake {
    wave: Ref,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct RawDialogGroup {
    sound: Ref,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct RawIntervalNode {
    threshold: Ref,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct RawValueConnection {
    target_node: Ref,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct RawSourced {
    source: Ref,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct RawIntegerValue {
    value: i64,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct RawQueueGroup {
    name: String,
    polyphony: i64,
}

const SYSTEM: &str = "sound/systems/vo_system";

/// Global constants and queue groups of the VO system asset.
struct System {
    ebx: Ebx,
    by_guid: HashMap<Guid, usize>,
}

impl System {
    /// Integer value of a `VoiceOverGlobalConstantValue` instance.
    fn constant(&self, instance: &Guid) -> Option<f32> {
        let inst = &self.ebx.instances[*self.by_guid.get(instance)?];
        let global: RawSourced = from_instance(&self.ebx, inst).ok()?;
        Some(self.ebx.read_ref::<RawIntegerValue>(&global.source)?.ok()?.value as f32)
    }
}

/// Seconds of an interval node: threshold → constant node → global constant.
fn interval_secs(ebx: &Ebx, system: &System, node: &Ref) -> Option<f32> {
    let interval: RawIntervalNode = ebx.read_ref(node)?.ok()?;
    let connection: RawValueConnection = ebx.read_ref(&interval.threshold)?.ok()?;
    let constant: RawSourced = ebx.read_ref(&connection.target_node)?.ok()?;
    let global: RawSourced = ebx.read_ref(&constant.source)?.ok()?;
    match global.source {
        Ref::Import { instance, .. } => system.constant(&instance),
        _ => None,
    }
}

/// Loads every VO logic asset of a language (`eng`).
pub fn load(archive: &Archive, names: &NameIndex, language: &str) -> Result<VoBank> {
    let system_ebx = Ebx::parse(&archive.read_ebx(SYSTEM)?).context("parsing VO system")?;
    let by_guid = system_ebx.instances.iter().enumerate().map(|(i, inst)| (inst.guid, i)).collect();
    let system = System { ebx: system_ebx, by_guid };
    let mut bank = VoBank::default();
    for inst in system.ebx.instances_of("VoiceOverConversationQueueGroup") {
        let q: RawQueueGroup = from_instance(&system.ebx, inst)?;
        bank.queues.insert(inst.guid, Queue { name: q.name, polyphony: q.polyphony.max(1) as usize });
    }
    let prefix = format!("sound/vo/{language}/logic/");
    let mut logics: Vec<String> = archive.ebx.keys().filter(|n| n.starts_with(&prefix)).cloned().collect();
    logics.sort();
    for name in logics {
        let ebx = Ebx::parse(&archive.read_ebx(&name)?).with_context(|| format!("parsing {name}"))?;
        let logic = name.rsplit('/').next().unwrap_or(&name).to_owned();
        let mut conversation_index: HashMap<usize, usize> = HashMap::new();
        for node in ebx.instances_of("VoiceOverEventNode") {
            let node: RawEventNode = from_instance(&ebx, node)?;
            let Some(event_inst) = ebx.resolve(&node.event) else { continue };
            let event: RawEvent = from_instance(&ebx, event_inst)?;
            let event_interval = interval_secs(&ebx, &system, &node.interval).unwrap_or(0.0);
            let mut conversations = Vec::new();
            for r in &node.relationship {
                let Ref::Instance(at) = r else { continue };
                if let Some(&i) = conversation_index.get(at) {
                    conversations.push(i);
                    continue;
                }
                let Some(Ok(c)) = ebx.read_ref::<RawConversationNode>(r) else { continue };
                let mut takes = Vec::new();
                let mut queue = None;
                if let Some(Ok(track)) = c.conversation.tracks.first().and_then(|t| ebx.read_ref::<RawTrack>(t)) {
                    if let Ref::Import { instance, .. } = track.queue_group {
                        queue = Some(instance);
                    }
                    if let Some(Ok(clip)) = track.clips.first().and_then(|c| ebx.read_ref::<RawClip>(c)) {
                        takes = clip.takes.iter().filter_map(|t| names.get(t.wave.file()?)).map(str::to_owned).collect();
                    }
                }
                let patch = c
                    .conversation
                    .groups
                    .first()
                    .and_then(|g| ebx.read_ref::<RawDialogGroup>(g)?.ok())
                    .and_then(|g| names.get(g.sound.file()?).map(str::to_owned));
                let interval = interval_secs(&ebx, &system, &c.interval).unwrap_or(0.0).max(event_interval);
                bank.conversations.push(Conversation {
                    priority: c.conversation.priority,
                    probability: (c.probability / 100.0).clamp(0.0, 1.0),
                    interval,
                    conditional: !c.condition.is_empty(),
                    queue,
                    takes,
                    patch,
                });
                conversation_index.insert(*at, bank.conversations.len() - 1);
                conversations.push(bank.conversations.len() - 1);
            }
            let index = bank.events.len();
            bank.by_guid.insert(event_inst.guid, index);
            bank.by_name.insert((logic.to_lowercase(), event.name.to_lowercase()), index);
            bank.events.push(VoEvent { logic: logic.clone(), name: event.name, conversations });
        }
    }
    Ok(bank)
}

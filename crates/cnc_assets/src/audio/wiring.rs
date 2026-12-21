//! How a unit or structure blueprint wires game events to sounds.
//!
//! Blueprints connect gameplay entities' events (selected, move order, weapon fired, construction
//! finished, ...) to `SoundEntityData` (a patch plus the patch event to send: `Play`, `Start`,
//! `Stop`, `Fire`) and `VoiceOverEventEntityData` (a VO event) through `EventConnections`. Logic
//! entities in between (gates, delays) are followed upstream. Health states (`HealthStateData`)
//! carry `SoundEffectEntityData` played when health drops below their threshold, and
//! `RtsUnitSoundsComponentData` names the UI click patches for orders.
//!
//! Source events are stored as name hashes; the ones a runtime can raise are listed in
//! [`Trigger`], identified by what they drive across every blueprint in the game.

use anyhow::{Context, Result};
use serde::Deserialize;

use crate::audio::patch::{PLAY, START, STOP};
use crate::blueprint::NameIndex;
use crate::ebx::{Ebx, Ref, from_instance};
use crate::fb::{Archive, Guid};

/// Game-side events that blueprints route to sounds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Trigger {
    Selected,
    MoveOrder,
    AttackOrder,
    AttackMoveOrder,
    /// Unit finished production / spawned.
    Created,
    WeaponFired,
    MoveStart,
    MoveStop,
    Death,
    /// Structure placed and started building.
    ConstructionStart,
    /// Structure finished building.
    ConstructionDone,
    /// Structure operating (idle loops).
    Ready,
    ProductionStart,
    ProductionStop,
    UnitProduced,
    /// Idle chatter on a random timer.
    Ambient,
    BeingAttacked,
}

/// (source event hash, trigger). Hashes are of the engine's event names, which the data doesn't
/// spell out; each is named after what it drives in every blueprint that uses it.
const SOURCE_EVENTS: &[(i32, Trigger)] = &[
    (154218826, Trigger::Selected),
    (-1331592748, Trigger::MoveOrder),
    (-519428790, Trigger::AttackOrder),
    (-1052642948, Trigger::AttackMoveOrder),
    (-617302042, Trigger::Created),
    (2096494298, Trigger::WeaponFired),
    (1791513708, Trigger::WeaponFired),
    (1076400181, Trigger::MoveStart),
    (-476223558, Trigger::MoveStop),
    (639999582, Trigger::Death),
    (-1933399881, Trigger::ConstructionStart),
    (1722383786, Trigger::ConstructionStart),
    (-1161974562, Trigger::ConstructionDone),
    (-1036968738, Trigger::Ready),
    (1378282214, Trigger::ProductionStart),
    (1273999100, Trigger::ProductionStart),
    (1929714199, Trigger::ProductionStop),
    (805395686, Trigger::ProductionStop),
    (629162300, Trigger::ProductionStop),
    (2070268645, Trigger::UnitProduced),
];

#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    /// Send `event` (a patch event name hash) to a patch.
    Patch { patch: String, event: u32 },
    /// Raise a VO event (instance GUID in its logic asset).
    Vo(Guid),
}

#[derive(Debug, Clone, Default)]
pub struct UnitSounds {
    pub bindings: Vec<(Trigger, Action)>,
    /// (health % threshold, patch), highest first.
    pub health_states: Vec<(f32, String)>,
    pub select_click: Option<String>,
    pub move_click: Option<String>,
    pub attack_click: Option<String>,
    pub attack_move_click: Option<String>,
}

impl UnitSounds {
    pub fn actions(&self, trigger: Trigger) -> impl Iterator<Item = &Action> {
        self.bindings.iter().filter(move |(t, _)| *t == trigger).map(|(_, a)| a)
    }
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "PascalCase", default)]
struct RawBlueprint {
    event_connections: Vec<RawConnection>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct RawConnection {
    source: Ref,
    target: Ref,
    source_event: RawEventSpec,
    target_event: RawEventSpec,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct RawEventSpec {
    id: i64,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct RawSoundEntity {
    sound: Ref,
    #[serde(default)]
    play_on_creation: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct RawVoEntity {
    vo_event: Ref,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct RawHealthState {
    objects: Vec<Ref>,
    health: f32,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct RawUnitSounds {
    move_sound: Ref,
    select_sound: Ref,
    attack_sound: Ref,
    attack_move_sound: Ref,
}

/// Entities that only pass events on; their inputs are followed instead.
const PASS_THROUGH: &[&str] = &["EventGateEntityData", "EventAndGateEntityData", "DelayEntityData", "SequenceEntityData"];

fn trigger_of(hash: i64) -> Option<Trigger> {
    SOURCE_EVENTS.iter().find(|(h, _)| *h == hash as i32).map(|(_, t)| *t)
}

/// Triggers reaching a connection's source, following pass-through logic upstream.
fn upstream(ebx: &Ebx, connections: &[RawConnection], source: &Ref, event: i64, depth: usize, out: &mut Vec<Trigger>) {
    let ty = ebx.resolve(source).map_or("", |i| i.type_name.as_str());
    if ty == "RandomDelayEntityData" {
        out.push(Trigger::Ambient);
    } else if PASS_THROUGH.contains(&ty) {
        if depth < 4 {
            for c in connections.iter().filter(|c| c.target == *source) {
                upstream(ebx, connections, &c.source, c.source_event.id, depth + 1, out);
            }
        }
    } else if let Some(t) = trigger_of(event) {
        out.push(t);
    }
}

/// Reads a blueprint's sound wiring. `names` must cover `sound/`; `vo_name` names VO events (to
/// tell "being attacked" chatter from idle chatter on animation-driven events).
pub fn load(archive: &Archive, names: &NameIndex, blueprint: &str, vo_name: impl Fn(&Guid) -> Option<String>) -> Result<UnitSounds> {
    let ebx = Ebx::parse(&archive.read_ebx(blueprint)?).with_context(|| format!("parsing {blueprint}"))?;
    let patch_of = |r: &Ref| r.file().and_then(|f| names.get(f)).map(str::to_owned);
    let mut connections = Vec::new();
    for inst in &ebx.instances {
        if let Ok(bp) = from_instance::<RawBlueprint>(&ebx, inst) {
            connections.extend(bp.event_connections);
        }
    }
    let type_of = |r: &Ref| ebx.resolve(r).map_or("", |i| i.type_name.as_str());

    let mut sounds = UnitSounds::default();
    for c in &connections {
        let action = match type_of(&c.target) {
            "SoundEntityData" => {
                let Some(Ok(s)) = ebx.read_ref::<RawSoundEntity>(&c.target) else { continue };
                let Some(patch) = patch_of(&s.sound) else { continue };
                Action::Patch { patch, event: c.target_event.id as u32 }
            }
            "VoiceOverEventEntityData" => {
                let Some(Ok(v)) = ebx.read_ref::<RawVoEntity>(&c.target) else { continue };
                let Ref::Import { instance, .. } = v.vo_event else { continue };
                Action::Vo(instance)
            }
            _ => continue,
        };
        let mut triggers = Vec::new();
        if type_of(&c.source) == "AntEventEntityData" {
            // Animation-driven chatter: the VO event's own name says which kind.
            if let Action::Vo(guid) = &action {
                let attacked = vo_name(guid).is_some_and(|n| n.to_lowercase().contains("beingattacked"));
                triggers.push(if attacked { Trigger::BeingAttacked } else { Trigger::Ambient });
            }
        } else {
            upstream(&ebx, &connections, &c.source, c.source_event.id, 0, &mut triggers);
        }
        triggers.dedup();
        for t in triggers {
            // Stops only stop (a gate fed by a stop can also feed a start), and a trigger sends one
            // event per patch (the data's gates pick one of several start events).
            if let Action::Patch { patch, event } = &action {
                let redundant = sounds.bindings.iter().any(|(bt, b)| *bt == t && matches!(b, Action::Patch { patch: p, .. } if p == patch));
                if (t == Trigger::MoveStop && *event != STOP) || redundant {
                    continue;
                }
            }
            let binding = (t, action.clone());
            if !sounds.bindings.contains(&binding) {
                sounds.bindings.push(binding);
            }
        }
    }
    // Loops stopped when movement ends are engine loops; their start is gated by logic this
    // runtime doesn't model, so start them when movement starts.
    let engine_loops: Vec<String> = sounds
        .bindings
        .iter()
        .filter_map(|(t, a)| match (t, a) {
            (Trigger::MoveStop, Action::Patch { patch, .. }) => Some(patch.clone()),
            _ => None,
        })
        .collect();
    for patch in engine_loops {
        let started = sounds.bindings.iter().any(|(t, b)| *t == Trigger::MoveStart && matches!(b, Action::Patch { patch: p, .. } if *p == patch));
        if !started {
            sounds.bindings.push((Trigger::MoveStart, Action::Patch { patch, event: START }));
        }
    }
    for inst in ebx.instances_of("SoundEntityData") {
        let Ok(s) = from_instance::<RawSoundEntity>(&ebx, inst) else { continue };
        if s.play_on_creation
            && let Some(patch) = patch_of(&s.sound)
        {
            sounds.bindings.push((Trigger::Created, Action::Patch { patch, event: PLAY }));
        }
    }
    for inst in ebx.instances_of("HealthStateData") {
        let Ok(h) = from_instance::<RawHealthState>(&ebx, inst) else { continue };
        for o in &h.objects {
            if type_of(o) == "SoundEffectEntityData"
                && let Some(Ok(s)) = ebx.read_ref::<RawSoundEntity>(o)
                && let Some(patch) = patch_of(&s.sound)
            {
                sounds.health_states.push((h.health, patch));
            }
        }
    }
    sounds.health_states.sort_by(|a, b| b.0.total_cmp(&a.0));
    if let Some(Ok(u)) = ebx.read_first::<RawUnitSounds>("RtsUnitSoundsComponentData") {
        sounds.select_click = patch_of(&u.select_sound);
        sounds.move_click = patch_of(&u.move_sound);
        sounds.attack_click = patch_of(&u.attack_sound);
        sounds.attack_move_click = patch_of(&u.attack_move_sound);
    }
    Ok(sounds)
}

/// Patches a level's layers start when the level loads (ambience beds), excluding music.
pub fn level_sounds(archive: &Archive, names: &NameIndex, level: &str) -> Vec<String> {
    let prefix = format!("{level}/");
    let mut layers: Vec<&String> = archive.ebx.keys().filter(|n| n.starts_with(&prefix) && n.contains("/layer")).collect();
    layers.sort();
    let mut out = Vec::new();
    for layer in layers {
        let Ok(data) = archive.read_ebx(layer) else { continue };
        let Ok(ebx) = Ebx::parse(&data) else { continue };
        for inst in ebx.instances_of("SoundEntityData") {
            let Ok(s) = from_instance::<RawSoundEntity>(&ebx, inst) else { continue };
            let Some(patch) = s.sound.file().and_then(|f| names.get(f)) else { continue };
            if s.play_on_creation && !patch.starts_with("sound/music/") && !out.iter().any(|p| p == patch) {
                out.push(patch.to_owned());
            }
        }
    }
    out
}

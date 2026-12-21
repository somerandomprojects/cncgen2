//! Effects a unit or structure blueprint attaches to itself, and when they run.
//!
//! `RtsEffectComponentData` places an effect blueprint on the unit: either at its own transform
//! (relative to the parent components it sits under) or on a skeleton bone, when a
//! `PropertyConnection` from the animatable component feeds the bone (source field = the bone's
//! name hash) into the effect's `Transform`. Effects run from `AutoStart`, or between the `Start`
//! and `Stop` events that `EventConnections` send them:
//!
//! - vehicles start driving dust and exhaust on move start and stop them on move stop;
//! - structures run a construction `SequenceEntityData` whose time is the build progress (a
//!   property connection from the structure); its bool tracks switch `CompareBoolEntityData`
//!   gates, which start and stop the build-up dust, welding and pouring effects;
//! - production starts a looping sequence whose start/stop events run steam and sparks.
//!
//! Health states (`HealthStateData`) hold damage smoke and fire as reference objects; a state's
//! objects exist while health is at or below its percentage and above the next one down.
//!
//! Effects behind other triggers (abilities, upgrades, research, gameplay buffs, breakable parts,
//! whose effects the shipped data leaves empty) are not listed.

use std::collections::HashMap;

use anyhow::{Context, Result};
use bevy::math::Mat4;
use bevy::prelude::Transform;

use crate::audio::patch::name_hash;
use crate::blueprint::NameIndex;
use crate::ebx::{Ebx, Value};
use crate::fb::Archive;

const START: u32 = name_hash("Start");
const TRANSFORM: u32 = name_hash("Transform");
/// `SequenceEntityData` output raised when it starts playing.
const SEQUENCE_STARTED: i32 = -1_193_365_339;
/// `CompareBoolEntityData` output for a true input.
const ON_TRUE: i32 = -1_433_512_622;
/// Source events (hashes of engine event names the data doesn't spell out), named after what
/// they drive in every blueprint that uses them; the same ids as `audio::wiring`.
const MOVE_START: i32 = 1_076_400_181;
const READY: i32 = -1_036_968_738;
const CONSTRUCTION_START: [i32; 2] = [-1_933_399_881, 1_722_383_786];
const PRODUCTION_START: [i32; 2] = [1_378_282_214, 1_273_999_100];
/// Logic entities that only pass events on; their inputs are followed instead.
const PASS_THROUGH: &[&str] = &["EventGateEntityData", "EventAndGateEntityData", "DelayEntityData"];

/// When an attached effect runs.
#[derive(Debug, Clone, PartialEq)]
pub enum When {
    Always,
    /// While the unit drives.
    Moving,
    /// While a structure builds units.
    Producing,
    /// Once a structure is operational.
    Ready,
    /// During construction, switching on and off at these build-progress keys (0..1), each
    /// holding until the next.
    Building(Vec<(f32, bool)>),
}

impl When {
    /// Whether a `Building` effect runs at `progress`; the last key at or before it decides.
    pub fn building_at(keys: &[(f32, bool)], progress: f32) -> bool {
        keys.iter().take_while(|(t, _)| *t <= progress).last().is_some_and(|(_, on)| *on)
    }
}

#[derive(Debug, Clone)]
pub struct AttachedEffect {
    /// Effect blueprint name.
    pub effect: String,
    /// Name hash of the bone the effect rides on.
    pub bone: Option<u32>,
    /// Placement in the unit's frame (Bevy space) when there is no bone, or the bone is missing.
    pub offset: Transform,
    pub when: When,
}

#[derive(Debug, Clone)]
pub struct DamageEffect {
    pub effect: String,
    /// Health fraction range the effect shows in: `(above, at_or_below]`.
    pub range: (f32, f32),
    pub offset: Transform,
}

#[derive(Debug, Clone, Default)]
pub struct UnitEffects {
    pub attached: Vec<AttachedEffect>,
    pub damage: Vec<DamageEffect>,
}

struct Connection {
    source: usize,
    target: usize,
    source_id: i32,
    target_id: i32,
}

/// 0-based index of an in-file instance reference.
fn index(v: Option<&Value>) -> Option<usize> {
    match v {
        Some(Value::Instance(i)) => i.checked_sub(1),
        _ => None,
    }
}

fn id(v: Option<&Value>) -> Option<i32> {
    v.and_then(Value::as_i64).map(|i| i as i32)
}

fn connections(ebx: &Ebx, field: &str, source_id: &str, target_id: &str) -> Vec<Connection> {
    let spec = |c: &Value, name: &str| -> Option<i32> {
        let f = c.field(name)?;
        // Event connections wrap the id in an `EventSpec`; property connections store it directly.
        id(f.field("Id")).or_else(|| id(Some(f)))
    };
    ebx.instances
        .iter()
        .flat_map(|i| i.value.field(field).map_or(&[][..], Value::items))
        .filter_map(|c| {
            Some(Connection {
                source: index(c.field("Source"))?,
                target: index(c.field("Target"))?,
                source_id: spec(c, source_id)?,
                target_id: spec(c, target_id)?,
            })
        })
        .collect()
}

struct Wiring<'a> {
    ebx: &'a Ebx,
    events: Vec<Connection>,
    properties: Vec<Connection>,
}

impl Wiring<'_> {
    fn type_of(&self, i: usize) -> &str {
        self.ebx.instances.get(i).map_or("", |i| i.type_name.as_str())
    }

    /// What starts an effect when `source` raises `event`, following logic entities upstream.
    fn condition(&self, source: usize, event: i32, depth: usize) -> Option<When> {
        if depth > 4 {
            return None;
        }
        let ty = self.type_of(source);
        let inputs = |target_event: u32| {
            self.events.iter().filter(move |c| c.target == source && c.target_id == target_event as i32).map(|c| (c.source, c.source_id))
        };
        match ty {
            _ if PASS_THROUGH.contains(&ty) => {
                self.events.iter().filter(|c| c.target == source).find_map(|c| self.condition(c.source, c.source_id, depth + 1))
            }
            "SequenceEntityData" if event == SEQUENCE_STARTED => inputs(START).find_map(|(s, e)| self.condition(s, e, depth + 1)),
            "CompareBoolEntityData" if event == ON_TRUE => self.building_track(source).map(When::Building),
            _ if event == MOVE_START => Some(When::Moving),
            _ if event == READY => Some(When::Ready),
            _ if PRODUCTION_START.contains(&event) => Some(When::Producing),
            _ if CONSTRUCTION_START.contains(&event) => Some(When::Building(vec![(0.0, true)])),
            _ => None,
        }
    }

    /// The construction-sequence track feeding a `CompareBool`, as progress keys. The sequence is
    /// a construction one when the structure drives its time.
    fn building_track(&self, compare: usize) -> Option<Vec<(f32, bool)>> {
        let feed = self.properties.iter().find(|c| c.target == compare && self.type_of(c.source) == "SequenceEntityData")?;
        let sequence = feed.source;
        let driven = self.properties.iter().any(|c| c.target == sequence && self.type_of(c.source).starts_with("RtsStructure"));
        if !driven {
            return None;
        }
        let seq = &self.ebx.instances[sequence].value;
        let length = seq.field("SequenceLength").and_then(Value::as_f32).filter(|l| *l > 0.0)?;
        let track = seq.field("PropertyTracks")?.items().iter().filter_map(|t| self.ebx.instance(t)).find(|t| {
            let track_id = t.value.field("Id").and_then(Value::as_i64).map(|i| i as i32);
            track_id == Some(feed.source_id)
        })?;
        let times = track.value.field("Times")?.items();
        let values = track.value.field("Values")?.items();
        Some(times.iter().zip(values).filter_map(|(t, v)| Some((t.as_f32()? / length, v.as_bool()?))).collect())
    }
}

/// Frostbite `LinearTransform` in Bevy space.
fn transform(v: Option<&Value>) -> Option<Mat4> {
    v.and_then(crate::level::linear_transform)
}

/// Reads a unit or structure blueprint's attached and damage effects. `names` must cover the
/// effect blueprints (`_rts/`).
pub fn load(archive: &Archive, names: &NameIndex, blueprint: &str) -> Result<UnitEffects> {
    let ebx = Ebx::parse(&archive.read_ebx(blueprint)?).with_context(|| format!("parsing {blueprint}"))?;
    let wiring = Wiring {
        ebx: &ebx,
        events: connections(&ebx, "EventConnections", "SourceEvent", "TargetEvent"),
        properties: connections(&ebx, "PropertyConnections", "SourceFieldId", "TargetFieldId"),
    };
    let import_name = |v: Option<&Value>| match v {
        Some(Value::Import(i)) => ebx.imports.get(*i).and_then(|(file, _)| names.get(file)).map(str::to_owned),
        _ => None,
    };
    // Components sit in their parents' frames.
    let mut parent: HashMap<usize, usize> = HashMap::new();
    for (i, inst) in ebx.instances.iter().enumerate() {
        for c in inst.value.field("Components").map_or(&[][..], Value::items) {
            if let Some(child) = index(Some(c)) {
                parent.entry(child).or_insert(i);
            }
        }
    }
    let local = |i: usize| transform(ebx.instances[i].value.field("Transform")).unwrap_or(Mat4::IDENTITY);
    let in_unit_frame = |mut i: usize| {
        let mut m = local(i);
        let mut depth = 0;
        while let Some(&p) = parent.get(&i) {
            // The entity itself (the outermost parent) is the unit frame.
            if !parent.contains_key(&p) || depth > 8 {
                break;
            }
            m = local(p) * m;
            i = p;
            depth += 1;
        }
        Transform::from_matrix(m)
    };

    let mut effects = UnitEffects::default();
    for (i, inst) in ebx.instances.iter().enumerate() {
        if inst.type_name != "RtsEffectComponentData" {
            continue;
        }
        let Some(effect) = import_name(inst.value.field("Effect")) else { continue };
        let when = if inst.value.field("AutoStart").and_then(Value::as_bool).unwrap_or(false) {
            Some(When::Always)
        } else {
            wiring.events.iter().filter(|c| c.target == i && c.target_id == START as i32).find_map(|c| wiring.condition(c.source, c.source_id, 0))
        };
        let Some(when) = when else { continue };
        let bone = wiring.properties.iter().find(|c| c.target == i && c.target_id == TRANSFORM as i32).map(|c| c.source_id as u32);
        effects.attached.push(AttachedEffect { effect, bone, offset: in_unit_frame(i), when });
    }

    let mut states: Vec<(f32, Vec<(String, Transform)>)> = ebx
        .instances_of("HealthStateData")
        .filter_map(|hs| {
            let health = hs.value.field("Health").and_then(Value::as_f32)? / 100.0;
            let objects = hs
                .value
                .field("Objects")
                .map_or(&[][..], Value::items)
                .iter()
                .filter_map(|o| ebx.instance(o))
                .filter(|o| o.type_name == "ReferenceObjectData")
                .filter_map(|o| {
                    let name = import_name(o.value.field("Blueprint"))?;
                    let is_effect = archive
                        .read_ebx(&name)
                        .ok()
                        .and_then(|d| Ebx::parse(&d).ok())
                        .is_some_and(|e| e.instances_of("EffectBlueprint").next().is_some());
                    is_effect.then(|| (name, Transform::from_matrix(transform(o.value.field("BlueprintTransform")).unwrap_or(Mat4::IDENTITY))))
                })
                .collect();
            Some((health, objects))
        })
        .collect();
    states.sort_by(|a, b| b.0.total_cmp(&a.0));
    for (k, (health, objects)) in states.iter().enumerate() {
        // The 0% state is the death, which plays its own detonation.
        if *health <= 0.0 {
            continue;
        }
        let below = states[k + 1..].iter().map(|(h, _)| *h).find(|h| h < health).unwrap_or(0.0);
        for (effect, offset) in objects {
            effects.damage.push(DamageEffect { effect: effect.clone(), range: (below, *health), offset: *offset });
        }
    }
    Ok(effects)
}

#[cfg(test)]
mod tests {
    use super::When;

    #[test]
    fn building_keys_hold_until_the_next() {
        // The command center's dust: off at 0, on from 0.002, off from 0.9.
        let keys = [(0.0, false), (0.002, true), (0.9, false)];
        assert!(!When::building_at(&keys, 0.0));
        assert!(When::building_at(&keys, 0.5));
        assert!(!When::building_at(&keys, 0.95));
    }

    #[test]
    fn building_before_the_first_key_is_off() {
        assert!(!When::building_at(&[(0.3, true)], 0.1));
        assert!(When::building_at(&[(0.3, true)], 0.3));
    }
}

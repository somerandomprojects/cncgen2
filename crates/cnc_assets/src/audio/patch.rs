//! Sound patches (`SoundPatchAsset`): the game's compiled audio graphs, read declaratively and
//! reduced to what a small runtime needs.
//!
//! Graph nodes talk through numbered value slots: an output port and every input port it drives
//! share a `ValueIndex`. Events arrive through `ReceiveNodeData` entries, each naming an
//! `AudioGraphEvent` by the hash of its name (`Play`, `Start`, `Stop`, `Fire`, ...). From the slots
//! this module derives, per sampler, which events start and release it, its random pitch and start
//! offset, and round-robin selection through switchers fed by sequence generators. Samplers feed
//! the patch's output node (cone = 3D, flat/direct = 2D), whose gain, distance curve and mix group
//! set the level. Scopes (`SoundScopeData`) cap how many instances of a patch family play at once.

use std::collections::HashMap;

use anyhow::{Context, Result};
use serde::Deserialize;

use crate::blueprint::NameIndex;
use crate::ebx::{Ebx, Ref};
use crate::fb::{Archive, Guid};

/// The game's name hash (djb2 with xor), as stored in `NameHash` and event ids.
pub const fn name_hash(name: &str) -> u32 {
    let b = name.as_bytes();
    let mut h: u32 = 5381;
    let mut i = 0;
    while i < b.len() {
        h = h.wrapping_mul(33) ^ b[i] as u32;
        i += 1;
    }
    h
}

/// Patch events blueprints send.
pub const PLAY: u32 = name_hash("Play");
pub const START: u32 = name_hash("Start");
pub const STOP: u32 = name_hash("Stop");
pub const FIRE: u32 = name_hash("Fire");

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutputKind {
    /// Positioned in the world, attenuated by distance.
    Cone,
    /// 2D (UI, announcements, music).
    Flat,
    Direct,
}

/// Piecewise curve over sorted (x, y) points, linear between them and clamped at the ends
/// (the data's splines are smooth enough that linear segments are within a dB).
#[derive(Debug, Clone, Default)]
pub struct Curve(pub Vec<(f32, f32)>);

impl Curve {
    pub fn eval(&self, x: f32) -> f32 {
        let p = &self.0;
        match p.iter().position(|&(px, _)| px > x) {
            None => p.last().map_or(0.0, |l| l.1),
            Some(0) => p[0].1,
            Some(i) => {
                let ((x0, y0), (x1, y1)) = (p[i - 1], p[i]);
                y0 + (y1 - y0) * ((x - x0) / (x1 - x0).max(1e-6))
            }
        }
    }
}

#[derive(Debug, Clone)]
pub struct Output {
    pub kind: OutputKind,
    pub gain_db: f32,
    /// Distance attenuation in dB over curve units ([`CURVE_UNITS_PER_METRE`]).
    pub curve: Curve,
    /// `MixGroup` instance, for per-bus volume.
    pub mix_group: Option<Guid>,
    /// Mixed relative to the HDR window (ambience beds opt out).
    pub hdr: bool,
}

/// Attenuation curves span 0–50 units with about -13 dB at 11 and -34 dB at 50; read as tens of
/// metres this fades a weapon over a few screens of an RTS view, which matches the game. Assumed;
/// the data doesn't name the unit.
pub const CURVE_UNITS_PER_METRE: f32 = 0.1;

impl Output {
    /// Distance attenuation in dB for a listener `metres` away (0 for 2D outputs).
    pub fn attenuation_db(&self, metres: f32) -> f32 {
        match self.kind {
            OutputKind::Cone if !self.curve.0.is_empty() => self.curve.eval(metres * CURVE_UNITS_PER_METRE),
            _ => 0.0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoopMode {
    /// One-shot.
    None,
    /// Loops until released, then stops.
    Forward,
    /// Loops until released, then jumps to the wave's tail segments.
    InstantRelease,
}

/// Something that starts or stops a sampler: a patch event, possibly routed through a switcher case.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Trigger {
    pub event: u32,
    /// (switcher index, case value): fires only when that switcher picks this case.
    pub case: Option<(usize, i64)>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Release {
    Event(u32),
    /// A one-shot timer started by an event, fired after a random period (s).
    After {
        event: u32,
        period: (f32, f32),
    },
}

#[derive(Debug, Clone)]
pub struct Sampler {
    /// `SoundWaveAsset` EBX name.
    pub wave: Option<String>,
    pub pitch: (f32, f32),
    /// Random start offset range, s.
    pub offset: (f32, f32),
    pub loop_mode: LoopMode,
    pub triggers: Vec<Trigger>,
    pub releases: Vec<Release>,
    /// Amplitude shaped by an ADSR envelope (fades in on start, out on release).
    pub envelope: bool,
}

/// Switcher picking one of its cases each time it's triggered.
#[derive(Debug, Clone)]
pub struct Switch {
    pub cases: Vec<i64>,
    /// Round-robin through cases (sequence generator) rather than random.
    pub sequential: bool,
}

#[derive(Debug, Clone)]
pub struct Patch {
    pub name: String,
    pub looping: bool,
    /// HDR loudness, dB.
    pub loudness: f32,
    pub outputs: Vec<Output>,
    pub samplers: Vec<Sampler>,
    pub switches: Vec<Switch>,
    pub start_event: Option<u32>,
    pub stop_event: Option<u32>,
    /// `SoundScopeData` instance limiting concurrent instances.
    pub scope: Option<Guid>,
}

/// A sampler to start for an event.
#[derive(Debug, Clone, Copy)]
pub struct Start {
    pub sampler: usize,
    pub pitch: f32,
    pub offset: f32,
}

impl Patch {
    pub fn output(&self) -> Option<&Output> {
        self.outputs.first()
    }

    /// Maps blueprint events onto the patch's own: `Play` and `Start` fall back to the default
    /// start event, `Stop` to the default stop event.
    fn resolve_event(&self, event: u32) -> u32 {
        let known = self.samplers.iter().any(|s| {
            s.triggers.iter().any(|t| t.event == event)
                || s.releases.iter().any(|r| matches!(r, Release::Event(e) | Release::After { event: e, .. } if *e == event))
        });
        match (known, event) {
            (true, _) => event,
            (false, PLAY | START | FIRE) => self.start_event.unwrap_or(event),
            (false, STOP) => self.stop_event.unwrap_or(event),
            _ => event,
        }
    }

    /// Samplers an event starts. `pick` chooses a switcher case: `pick(switch, cases)`.
    pub fn starts(&self, event: u32, rand: &mut impl FnMut() -> f32, pick: &mut impl FnMut(usize, &Switch) -> i64) -> Vec<Start> {
        let event = self.resolve_event(event);
        let mut picked: HashMap<usize, i64> = HashMap::new();
        let mut out = Vec::new();
        for (i, s) in self.samplers.iter().enumerate() {
            let fires = s.triggers.iter().any(|t| {
                t.event == event && t.case.is_none_or(|(sw, case)| *picked.entry(sw).or_insert_with(|| pick(sw, &self.switches[sw])) == case)
            });
            if fires && s.wave.is_some() {
                let lerp = |(a, b): (f32, f32), r: f32| a + (b - a) * r;
                out.push(Start { sampler: i, pitch: lerp(s.pitch, rand()), offset: lerp(s.offset, rand()) });
            }
        }
        out
    }

    /// Whether an event releases a sampler now, or after how long.
    pub fn release(&self, sampler: usize, event: u32, rand: &mut impl FnMut() -> f32) -> Option<f32> {
        let event = self.resolve_event(event);
        self.samplers[sampler].releases.iter().find_map(|r| match r {
            Release::Event(e) if *e == event => Some(0.0),
            Release::After { event: e, period: (a, b) } if *e == event => Some(a + (b - a) * rand()),
            _ => None,
        })
    }
}

#[derive(Deserialize, Default, Clone, Copy)]
#[serde(rename_all = "PascalCase", default)]
struct Port {
    value_index: usize,
    is_connected: bool,
    unconnected_value: f32,
}

impl Port {
    fn slot(&self) -> Option<usize> {
        self.is_connected.then_some(self.value_index)
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct RawPatch {
    graph: Ref,
    output_nodes: Vec<Ref>,
    loudness: f32,
    is_looping: bool,
    default_start_event: Ref,
    default_stop_event: Ref,
    scope: Ref,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct RawGraph {
    nodes: Vec<Ref>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct RawEvent {
    name_hash: i64,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct RawCurvePoint {
    x: f32,
    y: f32,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "PascalCase", default)]
struct RawCurve {
    points: Vec<RawCurvePoint>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct RawOutput {
    gain: f32,
    #[serde(default)]
    attenuation_curve: RawCurve,
    #[serde(default)]
    mix_group: Ref,
    #[serde(default)]
    enable_hdr: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct RawReceive {
    entries: Vec<Ref>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct RawReceiveEntry {
    out: Port,
    source: Ref,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct RawSampler {
    wave: Ref,
    base_pitch: f32,
    #[serde(rename = "Loop")]
    loop_mode: String,
    trigger: Port,
    release: Port,
    pitch: Port,
    offset: Port,
    amplitude: Port,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct RawNumberGenerator {
    min: f32,
    max: f32,
    y: Port,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct RawSequenceGenerator {
    value: Port,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct RawSwitcher {
    outputs: Vec<Ref>,
    trigger: Port,
    value: Port,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct RawSwitcherEntry {
    case_trigger: Port,
    case_value: f32,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct RawTimer {
    start: Port,
    period: Port,
    tick: Port,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct RawAdsr {
    release: Port,
    finished: Port,
}

/// What drives a value slot.
#[derive(Clone)]
enum Slot {
    Event(u32),
    Random(f32, f32),
    Sequence,
    Case {
        switch: usize,
        value: i64,
    },
    Tick {
        start: Option<usize>,
        period: Port,
    },
    /// An envelope's "finished" output, which follows its release input.
    EnvelopeDone {
        release: Option<usize>,
    },
}

fn instance_guid(r: &Ref) -> Option<Guid> {
    match r {
        Ref::Import { instance, .. } => Some(*instance),
        _ => None,
    }
}

/// Reads a `SoundPatchAsset`. `names` resolves the waves' file GUIDs to EBX names.
pub fn load_patch(archive: &Archive, names: &NameIndex, ebx_name: &str) -> Result<Patch> {
    let ebx = Ebx::parse(&archive.read_ebx(ebx_name)?).with_context(|| format!("parsing {ebx_name}"))?;
    let raw: RawPatch = ebx.read_first("SoundPatchAsset").context("not a SoundPatchAsset")??;
    let graph: RawGraph = ebx.read_ref(&raw.graph).context("patch has no graph")??;
    let event_hash = |r: &Ref| -> Option<u32> { ebx.read_ref::<RawEvent>(r)?.ok().map(|e| e.name_hash as u32) };
    let nodes: Vec<(&str, &Ref)> = graph.nodes.iter().filter_map(|r| ebx.resolve(r).map(|i| (i.type_name.as_str(), r))).collect();

    // Pass 1: who drives each slot.
    let mut slots: HashMap<usize, Slot> = HashMap::new();
    let mut switches = Vec::new();
    for &(ty, r) in &nodes {
        match ty {
            "ReceiveNodeData" => {
                let node: RawReceive = ebx.read_ref(r).context("receive")??;
                for e in &node.entries {
                    let entry: RawReceiveEntry = ebx.read_ref(e).context("receive entry")??;
                    if let (Some(slot), Some(h)) = (entry.out.slot(), event_hash(&entry.source)) {
                        slots.insert(slot, Slot::Event(h));
                    }
                }
            }
            "NumberGeneratorNodeData" => {
                let n: RawNumberGenerator = ebx.read_ref(r).context("number generator")??;
                if let Some(s) = n.y.slot() {
                    slots.insert(s, Slot::Random(n.min, n.max));
                }
            }
            "SequenceGeneratorNodeData" => {
                let n: RawSequenceGenerator = ebx.read_ref(r).context("sequence generator")??;
                if let Some(s) = n.value.slot() {
                    slots.insert(s, Slot::Sequence);
                }
            }
            "TimerNodeData" => {
                let n: RawTimer = ebx.read_ref(r).context("timer")??;
                if let Some(s) = n.tick.slot() {
                    slots.insert(s, Slot::Tick { start: n.start.slot(), period: n.period });
                }
            }
            "AdsrNodeData" => {
                let n: RawAdsr = ebx.read_ref(r).context("adsr")??;
                if let Some(s) = n.finished.slot() {
                    slots.insert(s, Slot::EnvelopeDone { release: n.release.slot() });
                }
            }
            _ => {}
        }
    }
    // Switchers need the generator slots in place to know their mode.
    let mut switch_triggers = Vec::new();
    for &(ty, r) in &nodes {
        if ty == "SwitcherNodeData" {
            let n: RawSwitcher = ebx.read_ref(r).context("switcher")??;
            let index = switches.len();
            let mut cases = Vec::new();
            for e in &n.outputs {
                let entry: RawSwitcherEntry = ebx.read_ref(e).context("switcher entry")??;
                let value = entry.case_value as i64;
                cases.push(value);
                if let Some(s) = entry.case_trigger.slot() {
                    slots.insert(s, Slot::Case { switch: index, value });
                }
            }
            let sequential = n.value.slot().and_then(|s| slots.get(&s)).is_some_and(|s| matches!(s, Slot::Sequence));
            switches.push(Switch { cases, sequential });
            switch_triggers.push(n.trigger.slot());
        }
    }

    let events_of = |slot: Option<usize>| -> Vec<u32> {
        match slot.and_then(|s| slots.get(&s)) {
            Some(Slot::Event(h)) => vec![*h],
            _ => Vec::new(),
        }
    };
    let triggers_of = |slot: Option<usize>| -> Vec<Trigger> {
        match slot.and_then(|s| slots.get(&s)) {
            Some(Slot::Event(h)) => vec![Trigger { event: *h, case: None }],
            Some(Slot::Case { switch, value }) => {
                events_of(switch_triggers[*switch]).into_iter().map(|event| Trigger { event, case: Some((*switch, *value)) }).collect()
            }
            _ => Vec::new(),
        }
    };
    let range_of = |port: Port, default: f32| -> (f32, f32) {
        match port.slot().and_then(|s| slots.get(&s)) {
            Some(Slot::Random(a, b)) => (*a, *b),
            _ if port.is_connected => (default, default),
            _ => (port.unconnected_value, port.unconnected_value),
        }
    };
    let releases_of = |slot: Option<usize>| -> Vec<Release> {
        match slot.and_then(|s| slots.get(&s)) {
            Some(Slot::Event(h)) => vec![Release::Event(*h)],
            Some(Slot::Tick { start, period }) => {
                let period = range_of(*period, period.unconnected_value);
                events_of(*start).into_iter().map(|event| Release::After { event, period }).collect()
            }
            Some(Slot::EnvelopeDone { release }) => events_of(*release).into_iter().map(Release::Event).collect(),
            _ => Vec::new(),
        }
    };

    // Pass 2: samplers.
    let mut samplers = Vec::new();
    for &(ty, r) in &nodes {
        if ty != "SamplerNodeData" {
            continue;
        }
        let n: RawSampler = ebx.read_ref(r).context("sampler")??;
        let wave = n.wave.file().and_then(|f| names.get(f)).map(str::to_owned);
        let pitch = range_of(n.pitch, 1.0);
        // An unconnected pitch port reads 0 in some patches; it means "unchanged".
        let pitch = if pitch.0 <= 0.0 { (1.0, 1.0) } else { pitch };
        samplers.push(Sampler {
            wave,
            pitch: (pitch.0 * n.base_pitch, pitch.1 * n.base_pitch),
            offset: if n.offset.is_connected { range_of(n.offset, 0.0) } else { (0.0, 0.0) },
            loop_mode: match n.loop_mode.as_str() {
                "LtForward" => LoopMode::Forward,
                "LtInstantRelease" => LoopMode::InstantRelease,
                _ => LoopMode::None,
            },
            triggers: triggers_of(n.trigger.slot()),
            releases: releases_of(n.release.slot()),
            envelope: n.amplitude.is_connected,
        });
    }

    let mut outputs = Vec::new();
    for r in &raw.output_nodes {
        let Some(inst) = ebx.resolve(r) else { continue };
        let kind = match inst.type_name.as_str() {
            "ConeOutputNodeData" => OutputKind::Cone,
            "FlatOutputNodeData" => OutputKind::Flat,
            _ => OutputKind::Direct,
        };
        let o: RawOutput = ebx.read_ref(r).context("output")??;
        let mut points: Vec<(f32, f32)> = o.attenuation_curve.points.iter().map(|p| (p.x, p.y)).collect();
        points.sort_by(|a, b| a.0.total_cmp(&b.0));
        outputs.push(Output { kind, gain_db: o.gain, curve: Curve(points), mix_group: instance_guid(&o.mix_group), hdr: o.enable_hdr });
    }

    Ok(Patch {
        name: ebx_name.to_owned(),
        looping: raw.is_looping,
        loudness: raw.loudness,
        outputs,
        samplers,
        switches,
        start_event: event_hash(&raw.default_start_event),
        stop_event: event_hash(&raw.default_stop_event),
        scope: instance_guid(&raw.scope),
    })
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct RawScope {
    name: String,
    default_strategy: Ref,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct RawStrategy {
    stages: Vec<Ref>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct RawMaxInstances {
    count: i64,
    keep_oldest: bool,
}

/// Instance limit of a sound scope.
#[derive(Debug, Clone)]
pub struct Scope {
    pub name: String,
    pub max: usize,
    /// When full, refuse new sounds instead of replacing the oldest.
    pub keep_oldest: bool,
}

/// Scopes declared in the audio system asset, by instance GUID.
pub fn load_scopes(archive: &Archive) -> Result<HashMap<Guid, Scope>> {
    let ebx = Ebx::parse(&archive.read_ebx("sound/systems/audiosystem")?)?;
    let mut scopes = HashMap::new();
    for inst in ebx.instances_of("SoundScopeData") {
        let raw: RawScope = crate::ebx::from_instance(&ebx, inst)?;
        let Some(Ok(strategy)) = ebx.read_ref::<RawStrategy>(&raw.default_strategy) else { continue };
        let limit = strategy.stages.iter().find_map(|s| ebx.read_ref::<RawMaxInstances>(s)?.ok());
        if let Some(limit) = limit.filter(|l| l.count > 0) {
            scopes.insert(inst.guid, Scope { name: raw.name, max: limit.count as usize, keep_oldest: limit.keep_oldest });
        }
    }
    Ok(scopes)
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct RawHdr {
    window_min_top: f32,
    window_size: f32,
    window_top_max_release_time: f32,
}

/// The HDR window: the loudest playing sound sets the top, everything is mixed relative to it.
#[derive(Debug, Clone, Copy)]
pub struct Hdr {
    pub min_top: f32,
    pub size: f32,
    pub release_time: f32,
}

impl Default for Hdr {
    fn default() -> Self {
        Hdr { min_top: 80.0, size: 80.0, release_time: 1.2 }
    }
}

pub fn load_hdr(archive: &Archive) -> Hdr {
    let read = || -> Option<RawHdr> {
        ["sound/systems/audiosystem", "sound/systems/master"].iter().find_map(|name| {
            let ebx = Ebx::parse(&archive.read_ebx(name).ok()?).ok()?;
            ebx.read_first("HdrSetting")?.ok()
        })
    };
    read().map_or_else(Hdr::default, |h| Hdr { min_top: h.window_min_top, size: h.window_size, release_time: h.window_top_max_release_time })
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct RawMixGroup {
    name: String,
    group_index: i64,
    parent_group_index: i64,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct RawMixer {
    default_preset: Ref,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct RawPreset {
    groups: Vec<RawPresetGroup>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct RawPresetGroup {
    group: Ref,
    attack_time: f32,
    release_time: f32,
    #[serde(default)]
    properties: Vec<RawProperty>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct RawProperty {
    property: i64,
    value: f32,
}

/// A mixer snapshot: gain offsets (dB) per mix group, faded in and out.
#[derive(Debug, Clone, Default)]
pub struct MixPreset {
    pub gains: HashMap<Guid, f32>,
    pub attack: f32,
    pub release: f32,
}

/// The game's mix bus tree and mixer presets.
#[derive(Debug, Clone, Default)]
pub struct Mixer {
    /// Group → (name, parent group).
    pub groups: HashMap<Guid, (String, Option<Guid>)>,
    /// Always-on preset.
    pub base: MixPreset,
    /// Situational presets by asset name (`statusupdates_dialog`, `player_power`, ...).
    pub presets: HashMap<String, MixPreset>,
}

impl Mixer {
    pub fn load(archive: &Archive) -> Result<Mixer> {
        let system = Ebx::parse(&archive.read_ebx("sound/systems/mixersystem")?)?;
        let mut by_index = HashMap::new();
        let mut raw_groups = Vec::new();
        for inst in system.instances_of("MixGroup") {
            let g: RawMixGroup = crate::ebx::from_instance(&system, inst)?;
            by_index.insert(g.group_index, inst.guid);
            raw_groups.push((inst.guid, g));
        }
        let groups =
            raw_groups.into_iter().map(|(guid, g)| (guid, (g.name, by_index.get(&g.parent_group_index).copied().filter(|p| *p != guid)))).collect();
        let mut mixer = Mixer { groups, ..Default::default() };
        let names: Vec<String> = archive.ebx.keys().filter(|n| n.starts_with("sound/systems/mixers/")).cloned().collect();
        for name in names {
            let ebx = Ebx::parse(&archive.read_ebx(&name)?)?;
            let Some(Ok(asset)) = ebx.read_first::<RawMixer>("MixerAsset") else { continue };
            let Some(Ok(preset)) = ebx.read_ref::<RawPreset>(&asset.default_preset) else { continue };
            let mut out = MixPreset { attack: 0.1, release: 0.2, ..Default::default() };
            for g in &preset.groups {
                out.attack = g.attack_time;
                out.release = g.release_time;
                // Property 0 is the group's volume in dB.
                if let (Some(group), Some(p)) = (instance_guid(&g.group), g.properties.iter().find(|p| p.property == 0)) {
                    out.gains.insert(group, p.value);
                }
            }
            let short = name.rsplit('/').next().unwrap_or(&name).to_owned();
            if short == "default_mixer" {
                mixer.base = out;
            } else {
                mixer.presets.insert(short, out);
            }
        }
        Ok(mixer)
    }

    pub fn group_name(&self, group: &Guid) -> &str {
        self.groups.get(group).map_or("?", |g| g.0.as_str())
    }

    /// Sum over a group and its ancestors of `gain(group)`.
    pub fn chain_db(&self, group: Option<Guid>, gain: impl Fn(&Guid) -> f32) -> f32 {
        let mut total = 0.0;
        let mut at = group;
        let mut depth = 0;
        while let Some(g) = at {
            total += gain(&g);
            at = self.groups.get(&g).and_then(|(_, parent)| *parent);
            depth += 1;
            if depth > 16 {
                break;
            }
        }
        total
    }
}

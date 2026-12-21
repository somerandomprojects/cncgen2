//! Game audio driven by the game's own sound wiring.
//!
//! Each unit's blueprint says which patch or voice-over event its events drive
//! ([`wiring`]); patches ([`patch`]) say which waves play, how they're randomised, looped and
//! released, and at what level on which mix bus; VO logic ([`crate::audio::vo`]) picks dialog
//! lines with priorities, probabilities, repeat intervals and per-queue polyphony.
//!
//! Mixing follows the game's model: a sound's level is its output gain, its mix group chain
//! (the default mixer preset, plus situational presets such as ducking under intel
//! announcements), and an HDR window — the loudest audible sound (patch loudness minus distance
//! attenuation) sets the window top and everything plays relative to it. Sound scopes cap
//! instances per family, keeping the loudest; a global voice cap does the same overall.
//! Positional sounds are attenuated by their patch's distance curve from the camera focus and
//! panned by their offset across the view.
//!
//! `CNC_SOUND_LOG=1` logs every started sound with its level, and a mix report every few seconds.

use std::collections::HashMap;
use std::sync::Arc;

use bevy::audio::{AudioSinkPlayback, PlaybackMode, SpatialAudioSink, SpatialListener, Volume};
use bevy::ecs::system::SystemParam;
use bevy::prelude::*;

use super::animation::{Dying, Hit};
use super::construction::UnderConstruction;
use super::control::{PLAYER, RtsCamera};
use super::outcome::MatchOver;
use super::production::Producer;
use super::units::{Health, PlayerId, Speed, Structure, Unit};
use super::{GameData, ViewStep};
use crate::audio::patch::{self, Hdr, LoopMode, Mixer, OutputKind, Patch, Scope};
use crate::audio::vo::{self, VoBank};
use crate::audio::wiring::{self, Action, Trigger, UnitSounds};
use crate::audio::{self, PcmAudio};
use crate::blueprint::{Faction, NameIndex};
use crate::fb::Guid;
pub use cnc_sim::sound::*;

/// Voices playing at once; beyond this the quietest gives way.
const MAX_VOICES: usize = 48;
/// Overall trim so the data's levels (output gain + mix chain, about +20–30 dB for a close weapon
/// at the top of the HDR window) land below full scale.
const TRIM_DB: f32 = -33.0;
/// No single voice goes above this.
const MAX_DB: f32 = -3.0;
/// Sounds quieter than this aren't started.
const MIN_DB: f32 = -60.0;
/// Listener ear spacing in panning space; emitters sit between the ears, so rodio's distance
/// attenuation never applies and only its left/right balance does (0.5–1 per ear).
const EAR_GAP: f32 = 0.5;
/// Speeds at which a unit starts and stops counting as moving, m/s, and how long it must be
/// slow before its engine loop stops (units brake and re-accelerate around obstacles).
const MOVING: (f32, f32) = (1.0, 0.3);
const STOP_AFTER: f32 = 0.6;
/// Seconds between idle-chatter attempts (each line's own repeat interval applies too).
const AMBIENT_EVERY: (f32, f32) = (12.0, 25.0);
/// Units don't announce themselves this soon after the start (the opening army is spawned then).
const STARTUP_QUIET: f32 = 2.0;
/// Minimum interval for "base under attack", s.
const ATTACKED_BASE_INTERVAL: f32 = 20.0;
/// The in-game soundtrack (the menu and Horde mode have their own assets).
const PLAYLIST: &str = "sound/music/waves/cnc_music_playlist_cues";
/// Patch the level plays the playlist through; its output sets the music level.
const MUSIC_PATCH: &str = "sound/music/cnc_music_playlist";
/// Mixer preset applied while intel announcements play.
const INTEL_DUCK: &str = "statusupdates_dialog";
/// Stingers the multiplayer level schematics play for their `MPDM_Victory_Music` and
/// `MPDM_Defeat_Music` sound IDs.
const VICTORY_MUSIC: &str = "sound/music/xlevel_mp_horde_victory_music";
const DEFEAT_MUSIC: &str = "sound/music/xlevel_mp_horde_defeat_music";
/// Mixer preset the level schematics switch on when the match ends: unit chatter, intel updates
/// and UI muted, the battle pulled down, the game-over announcement left clear.
const GAME_OVER_MIX: &str = "game_over_mixer";

pub fn plugin(app: &mut App) {
    app.add_systems(Startup, setup).add_systems(
        Update,
        (
            track_units,
            play_voices,
            play_effects,
            play_hits,
            structure_events,
            movement_loops,
            production_events,
            ambient_chatter,
            game_over,
            play_waves,
            play_music,
            mix,
        )
            .chain()
            .in_set(ViewStep::Presentation),
    );
}

/// Decoded audio for one wave variation.
#[derive(Clone)]
struct Clip {
    audio: Handle<PcmAudio>,
    tail: Option<Handle<PcmAudio>>,
    secs: f32,
    /// Largest absolute sample, 0–1.
    peak: f32,
}

/// Game sound data, loaded up front or on first use.
#[derive(Resource)]
struct Bank {
    names: NameIndex,
    vo: VoBank,
    mixer: Mixer,
    scopes: HashMap<Guid, Scope>,
    hdr: Hdr,
    patches: HashMap<String, Option<Arc<Patch>>>,
    units: HashMap<String, Arc<UnitSounds>>,
    waves: HashMap<String, Vec<audio::Variation>>,
    clips: HashMap<(String, usize, bool), Option<Clip>>,
    /// Logic asset prefix of the player's faction (`eu`, `apa`, `gla`).
    faction: Option<&'static str>,
}

impl Bank {
    fn patch(&mut self, data: &GameData, name: &str) -> Option<Arc<Patch>> {
        self.patches
            .entry(name.to_owned())
            .or_insert_with(|| match patch::load_patch(&data.archive, &self.names, name) {
                Ok(p) => Some(Arc::new(p)),
                Err(e) => {
                    warn!("sound patch {name}: {e:#}");
                    None
                }
            })
            .clone()
    }

    fn unit(&mut self, data: &GameData, def: &str) -> Arc<UnitSounds> {
        let (names, vo) = (&self.names, &self.vo);
        self.units
            .entry(def.to_owned())
            .or_insert_with(|| {
                Arc::new(wiring::load(&data.archive, names, def, |g| vo.by_guid(g).map(|e| e.name.clone())).unwrap_or_else(|e| {
                    warn!("sound wiring {def}: {e:#}");
                    UnitSounds::default()
                }))
            })
            .clone()
    }

    fn clip(&mut self, data: &GameData, assets: &mut Assets<PcmAudio>, wave: &str, pick: f32, looping: bool) -> Option<Clip> {
        let variations = self.waves.entry(wave.to_owned()).or_insert_with(|| {
            audio::variations(&data.archive, wave).unwrap_or_else(|e| {
                warn!("sound wave {wave}: {e:#}");
                Vec::new()
            })
        });
        if variations.is_empty() {
            return None;
        }
        let index = ((pick * variations.len() as f32) as usize).min(variations.len() - 1);
        let variation = variations[index].clone();
        self.clips
            .entry((wave.to_owned(), index, looping))
            .or_insert_with(|| {
                let decoded = if looping {
                    audio::decode_looping(&data.archive, &variation)
                        .map(|l| (l.body.to_looping_audio(), l.body.duration().as_secs_f32(), peak(&l.body), l.tail.map(|t| t.to_audio())))
                } else {
                    audio::decode_variation(&data.archive, &variation).map(|c| (c.to_audio(), c.duration().as_secs_f32(), peak(&c), None))
                };
                match decoded {
                    Ok((pcm, secs, peak, tail)) => Some(Clip { audio: assets.add(pcm), tail: tail.map(|t| assets.add(t)), secs, peak }),
                    Err(e) => {
                        warn!("sound wave {wave} #{index}: {e:#}");
                        None
                    }
                }
            })
            .clone()
    }

    /// Mix group chain gain with the active presets blended in.
    fn group_db(&self, group: Option<Guid>, presets: &HashMap<String, f32>) -> f32 {
        self.mixer.chain_db(group, |g| {
            let base = self.mixer.base.gains.get(g).copied().unwrap_or(0.0);
            presets.iter().fold(base, |acc, (name, w)| acc + w * self.mixer.presets.get(name).and_then(|p| p.gains.get(g)).copied().unwrap_or(0.0))
        })
    }

    fn group_named(&self, name: &str) -> Option<Guid> {
        self.mixer.groups.iter().find(|(_, (n, _))| n == name).map(|(g, _)| *g)
    }
}

fn peak(clip: &audio::SoundClip) -> f32 {
    clip.samples.iter().map(|s| s.unsigned_abs()).max().unwrap_or(0) as f32 / 32768.0
}

fn db_to_linear(db: f32) -> f32 {
    10f32.powf(db / 20.0)
}

/// How a voice's level relates to the HDR window.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum HdrMode {
    /// Loudness relative to the window top; loud sounds push quieter ones down.
    Window,
    /// Ducks only as far as the window rises above its floor (the soundtrack: its 65 dB loudness
    /// would otherwise sit 15 dB under the floor and vanish in any battle).
    Floor,
    /// Outside the window (patches with `EnableHdr` off, e.g. ambience beds); distance only.
    Off,
}

impl HdrMode {
    fn of(output: &patch::Output) -> Self {
        if output.hdr { HdrMode::Window } else { HdrMode::Off }
    }
}

/// A voice's level in dB and its HDR loudness (patch loudness after distance attenuation).
fn voice_db(bank: &Bank, mix: &Mix, patch: &Patch, at: Option<Vec3>, group: Option<Guid>, gain: f32, mode: HdrMode) -> (f32, f32) {
    let atten = match (at, patch.output()) {
        (Some(p), Some(out)) => out.attenuation_db(mix.distance(p)),
        _ => 0.0,
    };
    let loudness = patch.loudness + atten;
    let hdr = match mode {
        HdrMode::Window => loudness - mix.top,
        HdrMode::Floor => bank.hdr.min_top - mix.top,
        HdrMode::Off => atten,
    };
    ((gain + bank.group_db(group, &mix.presets) + hdr + TRIM_DB).min(MAX_DB), loudness)
}

/// Listener state and runtime bookkeeping.
#[derive(Resource)]
struct Mix {
    rng: u64,
    /// HDR window top, dB.
    top: f32,
    /// Situational mixer presets and how far each is faded in (0–1).
    presets: HashMap<String, f32>,
    switch_counters: HashMap<(String, usize), usize>,
    /// Last time each VO conversation played.
    said: HashMap<usize, f32>,
    focus: Vec3,
    right: Vec3,
    pan_range: f32,
    /// Sounds started this frame, not yet visible to queries: (scope, VO queue).
    pending: Vec<(Option<Guid>, Option<Guid>)>,
    next_ambient: f32,
    attacked_base_at: f32,
    log: bool,
    report_at: f32,
    started: usize,
    worst_peak: f32,
}

impl Mix {
    /// Uniform in [0, 1).
    fn rand(&mut self) -> f32 {
        // xorshift64*
        self.rng ^= self.rng >> 12;
        self.rng ^= self.rng << 25;
        self.rng ^= self.rng >> 27;
        (self.rng.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 40) as f32 / (1u64 << 24) as f32
    }

    fn pick(&mut self, len: usize) -> usize {
        ((self.rand() * len as f32) as usize).min(len.saturating_sub(1))
    }

    fn distance(&self, at: Vec3) -> f32 {
        (at - self.focus).xz().length()
    }

    fn pan(&self, at: Vec3) -> f32 {
        ((at - self.focus).dot(self.right) / self.pan_range).clamp(-1.0, 1.0)
    }
}

/// A playing voice.
#[derive(Component)]
struct Playing {
    patch: Arc<Patch>,
    /// Sampler of the patch (none for VO lines, music and tails).
    sampler: Option<usize>,
    owner: Option<Entity>,
    /// World position; `None` for 2D sounds.
    at: Option<Vec3>,
    group: Option<Guid>,
    /// Output gain, dB.
    gain: f32,
    hdr: HdrMode,
    scope: Option<Guid>,
    /// VO queue and conversation priority.
    queue: Option<(Guid, i64)>,
    release_at: Option<f32>,
    tail: Option<Handle<PcmAudio>>,
    /// Current level, dB, for voice stealing.
    db: f32,
    peak: f32,
}

impl Playing {
    fn new(patch: Arc<Patch>, at: Option<Vec3>, group: Option<Guid>, gain: f32, hdr: HdrMode, db: f32) -> Self {
        let scope = patch.scope;
        Playing { patch, sampler: None, owner: None, at, group, gain, hdr, scope, queue: None, release_at: None, tail: None, db, peak: 0.0 }
    }

    fn looping(&self) -> bool {
        self.sampler.is_some_and(|s| self.patch.samplers[s].loop_mode != LoopMode::None)
    }
}

/// Per-unit audio state.
#[derive(Component, Default)]
struct UnitAudio {
    moving: bool,
    slow_for: f32,
    /// Health states already passed (index into the blueprint's list).
    health_state: usize,
    queue_len: usize,
}

/// Where a sound plays.
#[derive(Clone, Copy)]
enum Place {
    World(Vec3),
    Ui,
}

/// Starts and stops sounds.
#[derive(SystemParam)]
struct Player<'w, 's> {
    commands: Commands<'w, 's>,
    bank: ResMut<'w, Bank>,
    mix: ResMut<'w, Mix>,
    assets: ResMut<'w, Assets<PcmAudio>>,
    data: Res<'w, GameData>,
    time: Res<'w, Time>,
    voices: Query<'w, 's, (Entity, &'static mut Playing)>,
}

impl Player<'_, '_> {
    fn now(&self) -> f32 {
        self.time.elapsed_secs()
    }

    /// Level a sound would play at right now, and its HDR loudness.
    fn level(&self, patch: &Patch, at: Option<Vec3>, group: Option<Guid>, gain: f32, mode: HdrMode) -> (f32, f32) {
        voice_db(&self.bank, &self.mix, patch, at, group, gain, mode)
    }

    /// Makes room for a sound at level `db` in `scope` (and globally); false if it should not play.
    fn admit(&mut self, scope: Option<Guid>, db: f32) -> bool {
        if let Some((s, limit)) = scope.and_then(|s| self.bank.scopes.get(&s).map(|l| (s, l.clone()))) {
            let in_scope: Vec<(Entity, f32)> = self.voices.iter().filter(|(_, p)| p.scope == Some(s)).map(|(e, p)| (e, p.db)).collect();
            let pending = self.mix.pending.iter().filter(|(p, _)| *p == Some(s)).count();
            if in_scope.len() + pending >= limit.max {
                match in_scope.iter().min_by(|a, b| a.1.total_cmp(&b.1)) {
                    Some(&(e, quietest)) if pending == 0 && !limit.keep_oldest && quietest < db => self.commands.entity(e).despawn(),
                    _ => return false,
                }
            }
        }
        if self.voices.iter().count() + self.mix.pending.len() >= MAX_VOICES {
            match self.voices.iter().map(|(e, p)| (e, p.db)).min_by(|a, b| a.1.total_cmp(&b.1)) {
                Some((e, quietest)) if quietest < db => self.commands.entity(e).despawn(),
                _ => return false,
            }
        }
        true
    }

    fn spawn_voice(&mut self, clip: &Clip, playing: Playing, speed: f32, offset: f32) -> Entity {
        let pan = playing.at.map_or(0.0, |p| self.mix.pan(p));
        let looping = playing.looping();
        let settings = PlaybackSettings {
            mode: PlaybackMode::Despawn,
            volume: Volume::Linear(db_to_linear(playing.db)),
            speed,
            spatial: playing.at.is_some(),
            start_position: (offset > 0.0 && !looping).then(|| std::time::Duration::from_secs_f32(offset.min(clip.secs * 0.9))),
            ..PlaybackSettings::DESPAWN
        };
        self.mix.worst_peak = self.mix.worst_peak.max(clip.peak * db_to_linear(playing.db));
        self.mix.started += 1;
        self.mix.pending.push((playing.scope, playing.queue.map(|q| q.0)));
        self.commands
            .spawn((
                AudioPlayer::<PcmAudio>(clip.audio.clone()),
                settings,
                Transform::from_xyz(pan * EAR_GAP * 0.5, 0.0, 0.0),
                Playing { peak: clip.peak, tail: clip.tail.clone(), ..playing },
            ))
            .id()
    }

    /// Sends `event` to a patch: releases the owner's looping voices it stops and starts the
    /// samplers it triggers.
    fn patch_event(&mut self, name: &str, event: u32, place: Place, owner: Option<Entity>, why: &str) {
        let Some(patch) = self.bank.patch(&self.data, name) else { return };
        let now = self.now();
        if let Some(owner) = owner {
            let r = self.mix.rand();
            for (_, mut p) in &mut self.voices {
                if p.owner == Some(owner)
                    && p.patch.name == patch.name
                    && let Some(s) = p.sampler
                    && let Some(delay) = patch.release(s, event, &mut || r)
                {
                    let at = now + delay;
                    p.release_at = Some(p.release_at.map_or(at, |t| t.min(at)));
                }
            }
        }
        let mut seed = self.mix.rand();
        let mut rng = self.mix.rng;
        let counters = &mut self.mix.switch_counters;
        let mut pick = |index: usize, sw: &patch::Switch| -> i64 {
            let n = sw.cases.len().max(1);
            let i = if sw.sequential {
                let c = counters.entry((patch.name.clone(), index)).or_default();
                *c += 1;
                *c % n
            } else {
                seed = (seed * 7.31 + 0.137).fract();
                ((seed * n as f32) as usize).min(n - 1)
            };
            sw.cases.get(i).copied().unwrap_or_default()
        };
        let mut rand = || {
            rng ^= rng << 13;
            rng ^= rng >> 7;
            rng ^= rng << 17;
            (rng >> 40) as f32 / (1u64 << 24) as f32
        };
        let starts = patch.starts(event, &mut rand, &mut pick);
        self.mix.rng = rng | 1;
        let Some(output) = patch.output().cloned() else { return };
        let at = match (place, output.kind) {
            (Place::World(p), OutputKind::Cone) => Some(p),
            _ => None,
        };
        for start in starts {
            let sampler = &patch.samplers[start.sampler];
            let looping = sampler.loop_mode != LoopMode::None;
            // One looping voice per sampler per owner.
            if looping
                && owner.is_some()
                && self
                    .voices
                    .iter()
                    .any(|(_, p)| p.owner == owner && p.patch.name == patch.name && p.sampler == Some(start.sampler) && p.release_at.is_none())
            {
                continue;
            }
            let mode = HdrMode::of(&output);
            let (db, loudness) = self.level(&patch, at, output.mix_group, output.gain_db, mode);
            let below_window = mode == HdrMode::Window && loudness < self.mix.top - self.bank.hdr.size;
            if db < MIN_DB || below_window || !self.admit(patch.scope, db) {
                continue;
            }
            let Some(wave) = sampler.wave.clone() else { continue };
            let pick = self.mix.rand();
            let Some(clip) = self.bank.clip(&self.data, &mut self.assets, &wave, pick, looping) else { continue };
            if self.mix.log {
                info!(
                    "[sound] {why}: {} sampler {} wave {} db {db:.1} dist {:.0} pitch {:.2}{}",
                    patch.name,
                    start.sampler,
                    wave.rsplit('/').next().unwrap_or(&wave),
                    at.map_or(0.0, |p| self.mix.distance(p)),
                    start.pitch,
                    if looping { " loop" } else { "" }
                );
            }
            let playing =
                Playing { sampler: Some(start.sampler), owner, ..Playing::new(patch.clone(), at, output.mix_group, output.gain_db, mode, db) };
            self.spawn_voice(&clip, playing, start.pitch, start.offset);
        }
    }

    /// Raises a VO event: picks a conversation that may play now and speaks its line.
    /// `prefer` favours conversations whose patch name contains it (the data's conditions, e.g.
    /// "being attacked" vs "idle" chatter, aren't evaluated).
    fn vo_event(&mut self, event: usize, place: Place, owner: Option<Entity>, prefer: Option<&str>, why: &str) -> bool {
        let now = self.now();
        let ev = &self.bank.vo.events[event];
        let mut candidates: Vec<usize> = ev
            .conversations
            .iter()
            .copied()
            .filter(|c| {
                let conv = &self.bank.vo.conversations[*c];
                !conv.takes.is_empty() && self.mix.said.get(c).is_none_or(|t| now - t >= conv.interval)
            })
            .collect();
        if let Some(prefer) = prefer {
            let preferred: Vec<usize> =
                candidates.iter().copied().filter(|c| self.bank.vo.conversations[*c].patch.as_deref().is_some_and(|p| p.contains(prefer))).collect();
            if !preferred.is_empty() {
                candidates = preferred;
            }
        }
        if candidates.is_empty() {
            return false;
        }
        let chosen = candidates[self.mix.pick(candidates.len())];
        let conv = self.bank.vo.conversations[chosen].clone();
        if self.mix.rand() > conv.probability {
            return false;
        }
        // Queue polyphony: a higher-priority line interrupts the lowest one playing.
        if let Some(queue) = conv.queue {
            let polyphony = self.bank.vo.queues.get(&queue).map_or(1, |q| q.polyphony);
            let playing: Vec<(Entity, i64)> = self.voices.iter().filter_map(|(e, p)| p.queue.filter(|q| q.0 == queue).map(|q| (e, q.1))).collect();
            let pending = self.mix.pending.iter().filter(|(_, q)| *q == Some(queue)).count();
            if playing.len() + pending >= polyphony {
                match playing.iter().min_by_key(|(_, prio)| *prio) {
                    Some(&(e, prio)) if pending == 0 && prio < conv.priority => self.commands.entity(e).despawn(),
                    _ => return false,
                }
            }
        }
        let Some(patch) = conv.patch.as_deref().and_then(|p| self.bank.patch(&self.data, p)) else { return false };
        let Some(output) = patch.output().cloned() else { return false };
        let at = match (place, output.kind) {
            (Place::World(p), OutputKind::Cone) => Some(p),
            _ => None,
        };
        let mode = HdrMode::of(&output);
        let (db, _) = self.level(&patch, at, output.mix_group, output.gain_db, mode);
        if db < MIN_DB {
            return false;
        }
        let take = conv.takes[self.mix.pick(conv.takes.len())].clone();
        let pick = self.mix.rand();
        let Some(clip) = self.bank.clip(&self.data, &mut self.assets, &take, pick, false) else { return false };
        self.mix.said.insert(chosen, now);
        if self.mix.log {
            let ev = &self.bank.vo.events[event];
            info!(
                "[vo] {why}: {}/{} prio {} line {} via {} db {db:.1}",
                ev.logic,
                ev.name,
                conv.priority,
                take.rsplit('/').next().unwrap_or(&take),
                patch.name.rsplit('/').next().unwrap_or(&patch.name)
            );
        }
        let playing = Playing {
            owner,
            scope: None,
            queue: conv.queue.map(|q| (q, conv.priority)),
            ..Playing::new(patch.clone(), at, output.mix_group, output.gain_db, mode, db)
        };
        self.spawn_voice(&clip, playing, 1.0, 0.0);
        true
    }

    /// Runs a unit's blueprint wiring for one trigger. VO only plays when `speak`.
    fn trigger(&mut self, def: &str, trigger: Trigger, at: Vec3, owner: Option<Entity>, speak: bool, prefer: Option<&str>) {
        let sounds = self.bank.unit(&self.data, def);
        let why = format!("{} {trigger:?}", def.rsplit('/').next().unwrap_or(def));
        for action in sounds.actions(trigger) {
            match action {
                Action::Patch { patch, event } => self.patch_event(patch, *event, Place::World(at), owner, &why),
                Action::Vo(guid) if speak => {
                    if let Some(index) = self.bank.vo.index_of(guid) {
                        self.vo_event(index, Place::World(at), owner, prefer, &why);
                    }
                }
                Action::Vo(_) => {}
            }
        }
    }

    /// Faction intel announcement by event name (`Intel_Officer_Attacked_Base`).
    fn intel(&mut self, name: &str) -> bool {
        let Some(faction) = self.bank.faction else { return false };
        let logic = format!("{faction}_intel_responses");
        let prefixed = format!("{}_{name}", faction.to_uppercase());
        let index = self.bank.vo.index_by_name(&logic, name).or_else(|| self.bank.vo.index_by_name(&logic, &prefixed));
        index.is_some_and(|i| self.vo_event(i, Place::Ui, None, None, "intel"))
    }
}

fn setup(mut commands: Commands, data: Res<GameData>) {
    let names = NameIndex::build(&data.archive, &["sound/"]).unwrap_or_else(|e| {
        warn!("sound names: {e:#}");
        NameIndex::build(&data.archive, &[]).expect("empty name index")
    });
    let vo = vo::load(&data.archive, &names, "eng").unwrap_or_else(|e| {
        warn!("voice-over: {e:#}");
        VoBank::default()
    });
    let mixer = Mixer::load(&data.archive).unwrap_or_else(|e| {
        warn!("mixer: {e:#}");
        Mixer::default()
    });
    let scopes = patch::load_scopes(&data.archive).unwrap_or_else(|e| {
        warn!("sound scopes: {e:#}");
        HashMap::new()
    });
    let hdr = patch::load_hdr(&data.archive);
    let log = std::env::var_os("CNC_SOUND_LOG").is_some_and(|v| v != "0");
    if log {
        info!(
            "[sound] {} VO events, {} conversations, {} scopes, {} mix groups, presets {:?}, HDR top {} size {}",
            vo.events.len(),
            vo.conversations.len(),
            scopes.len(),
            mixer.groups.len(),
            mixer.presets.keys().collect::<Vec<_>>(),
            hdr.min_top,
            hdr.size
        );
    }
    let tracks = audio::variations(&data.archive, PLAYLIST).unwrap_or_else(|e| {
        warn!("music: {e:#}");
        Vec::new()
    });
    commands.insert_resource(Music { tracks, next: 0, playing: None, ambience_started: false, over: false });
    commands.insert_resource(Bank {
        names,
        vo,
        mixer,
        scopes,
        hdr,
        patches: HashMap::new(),
        units: HashMap::new(),
        waves: HashMap::new(),
        clips: HashMap::new(),
        faction: None,
    });
    commands.insert_resource(Mix {
        rng: 0x9E37_79B9_7F4A_7C15,
        top: hdr.min_top,
        presets: HashMap::new(),
        switch_counters: HashMap::new(),
        said: HashMap::new(),
        focus: Vec3::ZERO,
        right: Vec3::X,
        pan_range: 100.0,
        pending: Vec::new(),
        next_ambient: AMBIENT_EVERY.0,
        attacked_base_at: f32::NEG_INFINITY,
        log,
        report_at: 5.0,
        started: 0,
        worst_peak: 0.0,
    });
    // Emitters are placed between the ears (see `EAR_GAP`); the listener stays at the origin.
    commands.spawn((SpatialListener::new(EAR_GAP), Transform::IDENTITY));
}

/// New units: audio state, the player's faction, and their "created" wiring.
fn track_units(mut player: Player, added: Query<(Entity, &Unit, &PlayerId, &Transform, Has<Structure>, Has<UnderConstruction>), Added<Unit>>) {
    let quiet = player.now() < STARTUP_QUIET;
    for (e, unit, team, tf, structure, building) in &added {
        player.commands.entity(e).insert(UnitAudio::default());
        if *team == PLAYER && player.bank.faction.is_none() {
            player.bank.faction = match player.data.catalog.unit(&unit.def).and_then(|d| d.faction) {
                Some(Faction::Eu) => Some("eu"),
                Some(Faction::Apa) => Some("apa"),
                Some(Faction::Gla) => Some("gla"),
                _ => None,
            };
        }
        player.trigger(&unit.def, Trigger::Created, tf.translation, Some(e), *team == PLAYER && !quiet, None);
        if structure && !building {
            player.trigger(&unit.def, Trigger::Ready, tf.translation, Some(e), false, None);
        }
    }
}

fn play_voices(mut player: Player, mut voices: MessageReader<Voice>, units: Query<(&Unit, &PlayerId, &Transform)>) {
    for voice in voices.read() {
        let Ok((unit, team, tf)) = units.get(voice.unit) else { continue };
        if *team != PLAYER {
            continue;
        }
        let sounds = player.bank.unit(&player.data, &unit.def);
        let (trigger, click) = match voice.line {
            VoiceLine::Select | VoiceLine::SelectMulti => (Trigger::Selected, &sounds.select_click),
            VoiceLine::Move => (Trigger::MoveOrder, &sounds.move_click),
            VoiceLine::Attack => (Trigger::AttackOrder, &sounds.attack_click),
        };
        if let Some(click) = click {
            player.patch_event(click, patch::PLAY, Place::Ui, None, "click");
        }
        player.trigger(&unit.def, trigger, tf.translation, Some(voice.unit), true, None);
    }
}

fn play_effects(mut player: Player, mut effects: MessageReader<Sfx>) {
    for fx in effects.read() {
        let trigger = match fx.kind {
            SfxKind::Fire => Trigger::WeaponFired,
            SfxKind::Death => Trigger::Death,
        };
        player.trigger(&fx.unit, trigger, fx.at.to_vec3(), None, false, None);
        if fx.kind == SfxKind::Death {
            // The 0 % health state is the destruction sound.
            let sounds = player.bank.unit(&player.data, &fx.unit);
            if let Some((_, patch)) = sounds.health_states.iter().find(|(h, _)| *h <= 0.0) {
                player.patch_event(patch, patch::PLAY, Place::World(fx.at.to_vec3()), None, "destroyed");
            }
        }
    }
}

/// Damage states, "being attacked" chatter and "base under attack" intel.
fn play_hits(
    mut player: Player,
    mut hits: MessageReader<Hit>,
    mut units: Query<(&Unit, &PlayerId, &Transform, &Health, Has<Structure>, &mut UnitAudio), Without<Dying>>,
) {
    for hit in hits.read() {
        let Ok((unit, team, tf, health, structure, mut state)) = units.get_mut(hit.target) else { continue };
        let sounds = player.bank.unit(&player.data, &unit.def);
        let pct = 100.0 * health.hp.to_f32() / health.max.to_f32().max(1.0);
        while let Some((threshold, patch)) = sounds.health_states.get(state.health_state) {
            if *threshold <= 0.0 || pct > *threshold {
                break;
            }
            state.health_state += 1;
            player.patch_event(patch, patch::PLAY, Place::World(tf.translation), None, "damaged");
        }
        if *team != PLAYER {
            continue;
        }
        if structure {
            let now = player.now();
            if now - player.mix.attacked_base_at >= ATTACKED_BASE_INTERVAL && player.intel("Intel_Officer_Attacked_Base") {
                player.mix.attacked_base_at = now;
            }
        } else {
            player.trigger(&unit.def, Trigger::BeingAttacked, tf.translation, Some(hit.target), true, None);
            player.trigger(&unit.def, Trigger::Ambient, tf.translation, Some(hit.target), true, Some("beingattacked"));
        }
    }
}

fn structure_events(
    mut player: Player,
    started: Query<(Entity, &Unit, &PlayerId, &Transform), Added<UnderConstruction>>,
    mut finished: RemovedComponents<UnderConstruction>,
    units: Query<(&Unit, &PlayerId, &Transform)>,
) {
    for (e, unit, team, tf) in &started {
        player.trigger(&unit.def, Trigger::ConstructionStart, tf.translation, Some(e), *team == PLAYER, None);
    }
    for e in finished.read() {
        let Ok((unit, team, tf)) = units.get(e) else { continue };
        player.trigger(&unit.def, Trigger::ConstructionDone, tf.translation, Some(e), *team == PLAYER, None);
        player.trigger(&unit.def, Trigger::Ready, tf.translation, Some(e), false, None);
    }
}

/// Engine loops: started when a unit starts moving, released (with their tail) when it stops or dies.
fn movement_loops(mut player: Player, mut units: Query<(Entity, &Unit, &Transform, &Speed, &mut UnitAudio, Has<Dying>)>) {
    let dt = player.time.delta_secs();
    for (e, unit, tf, speed, mut state, dying) in &mut units {
        let speed = speed.0.abs().to_f32();
        state.slow_for = if speed < MOVING.1 { state.slow_for + dt } else { 0.0 };
        let moving = !dying && if state.moving { state.slow_for < STOP_AFTER } else { speed > MOVING.0 };
        if moving == state.moving {
            continue;
        }
        state.moving = moving;
        let trigger = if moving { Trigger::MoveStart } else { Trigger::MoveStop };
        player.trigger(&unit.def, trigger, tf.translation, Some(e), false, None);
    }
}

fn production_events(mut player: Player, mut producers: Query<(Entity, &Unit, &Transform, &Producer, &mut UnitAudio)>) {
    for (e, unit, tf, producer, mut state) in &mut producers {
        let len = producer.queue.len();
        if len == state.queue_len {
            continue;
        }
        let previous = std::mem::replace(&mut state.queue_len, len);
        if previous == 0 {
            player.trigger(&unit.def, Trigger::ProductionStart, tf.translation, Some(e), false, None);
        }
        if len < previous {
            player.trigger(&unit.def, Trigger::UnitProduced, tf.translation, Some(e), false, None);
        }
        if len == 0 {
            player.trigger(&unit.def, Trigger::ProductionStop, tf.translation, Some(e), false, None);
        }
    }
}

/// Idle chatter: now and then a random player unit says its ambient line.
fn ambient_chatter(mut player: Player, units: Query<(Entity, &Unit, &PlayerId, &Transform), (Without<Structure>, Without<Dying>)>) {
    let now = player.now();
    if now < player.mix.next_ambient {
        return;
    }
    let (a, b) = AMBIENT_EVERY;
    player.mix.next_ambient = now + a + (b - a) * player.mix.rand();
    let mine: Vec<(Entity, &Unit, Vec3)> = units.iter().filter(|(_, _, t, _)| **t == PLAYER).map(|(e, u, _, tf)| (e, u, tf.translation)).collect();
    if mine.is_empty() {
        return;
    }
    let (e, unit, at) = mine[player.mix.pick(mine.len())];
    player.trigger(&unit.def, Trigger::Ambient, at, Some(e), true, Some("idle"));
}

/// End of the match: the soundtrack gives way to the victory or defeat stinger under the
/// game-over mix, and the intel officer announces the result.
fn game_over(
    mut player: Player,
    mut over: MessageReader<MatchOver>,
    mut music: ResMut<Music>,
    tracks: Query<Entity, With<MusicTrack>>,
    mut waves: MessageWriter<PlayWave>,
    players: Res<super::players::Players>,
) {
    let Some(MatchOver { winner }) = over.read().last().copied() else { return };
    let victory = winner.is_some() && winner == players.get(PLAYER).map(|p| p.team);
    music.over = true;
    for e in &tracks {
        player.commands.entity(e).despawn();
    }
    player.mix.presets.insert(GAME_OVER_MIX.to_owned(), 1.0);
    player.patch_event(if victory { VICTORY_MUSIC } else { DEFEAT_MUSIC }, patch::PLAY, Place::Ui, None, "game over");
    let outcome = if victory { "victory" } else { "defeat" };
    if player.intel(&format!("Intel_Officer_{}", if victory { "Victory" } else { "Defeat" })) {
        return;
    }
    // Only the EU intel logic wires these events; the other factions ship just the lines.
    let (folder, prefix) = match player.bank.faction {
        Some("apa") => ("apa", "au"),
        Some("gla") => ("gla", "gu"),
        _ => ("eu", "eu"),
    };
    waves.write(PlayWave(format!("sound/vo/eng/waves/intel_responses/{folder}/{prefix}_intel_officer_{outcome}")));
}

/// Taunts and other loose lines: 2D on the generals' dialog bus.
fn play_waves(mut player: Player, mut requests: MessageReader<PlayWave>) {
    for PlayWave(wave) in requests.read() {
        let pick = player.mix.rand();
        let Some(clip) = player.bank.clip(&player.data, &mut player.assets, wave, pick, false) else { continue };
        let group = player.bank.group_named("VO_Generals");
        // Level of a typical dialog patch: no output gain, loudness at the window top.
        let db = player.bank.group_db(group, &player.mix.presets) + TRIM_DB;
        let patch = Arc::new(Patch {
            name: wave.clone(),
            looping: false,
            loudness: player.mix.top,
            outputs: Vec::new(),
            samplers: Vec::new(),
            switches: Vec::new(),
            start_event: None,
            stop_event: None,
            scope: None,
        });
        player.spawn_voice(&clip, Playing::new(patch, None, group, 0.0, HdrMode::Window, db), 1.0, 0.0);
    }
}

/// Plays the soundtrack's tracks one after another, decoding each when it starts, and starts the
/// level's ambience beds once.
#[derive(Resource)]
struct Music {
    tracks: Vec<audio::Variation>,
    next: usize,
    playing: Option<Entity>,
    ambience_started: bool,
    /// The match is over: the soundtrack has stopped for good.
    over: bool,
}

#[derive(Component)]
struct MusicTrack;

fn play_music(mut player: Player, view: Res<super::ViewData>, mut music: ResMut<Music>, tracks: Query<(), With<MusicTrack>>) {
    if !music.ambience_started {
        music.ambience_started = true;
        for patch in wiring::level_sounds(&player.data.archive, &player.bank.names, &view.level.name) {
            player.patch_event(&patch, patch::PLAY, Place::Ui, None, "level");
        }
    }
    if music.over || music.playing.is_some_and(|e| tracks.contains(e)) || music.tracks.is_empty() {
        return;
    }
    // Tracks are visited in a fixed stride so the order varies but stays deterministic.
    let index = music.next % music.tracks.len();
    music.next += 7;
    let Some(patch) = player.bank.patch(&player.data, MUSIC_PATCH) else { return };
    let output = patch.output().cloned();
    let group = output.as_ref().and_then(|o| o.mix_group).or_else(|| player.bank.group_named("Music"));
    let gain = output.map_or(0.0, |o| o.gain_db);
    let (db, _) = player.level(&patch, None, group, gain, HdrMode::Floor);
    music.playing = match audio::decode_variation(&player.data.archive, &music.tracks[index]) {
        Ok(clip) => {
            let peak = peak(&clip);
            let handle = player.assets.add(clip.to_audio());
            if player.mix.log {
                info!("[sound] music track {index} db {db:.1}");
            }
            let playing = Playing { peak, scope: None, ..Playing::new(patch, None, group, gain, HdrMode::Floor, db) };
            let settings = PlaybackSettings::DESPAWN.with_volume(Volume::Linear(db_to_linear(db)));
            Some(player.commands.spawn((AudioPlayer::<PcmAudio>(handle), settings, playing, MusicTrack)).id())
        }
        Err(e) => {
            warn!("music track {index}: {e:#}");
            None
        }
    };
}

/// Per-frame mix: listener, mixer presets, HDR window, voice levels and panning, releases.
#[allow(clippy::type_complexity)]
fn mix(
    mut commands: Commands,
    time: Res<Time>,
    bank: Res<Bank>,
    mut mix: ResMut<Mix>,
    camera: Single<(&RtsCamera, &GlobalTransform)>,
    owners: Query<&GlobalTransform, Without<Dying>>,
    mut voices: Query<(Entity, &mut Playing, &mut Transform, Option<&mut SpatialAudioSink>, Option<&mut AudioSink>)>,
) {
    let now = time.elapsed_secs();
    let dt = time.delta_secs();
    mix.pending.clear();
    let (cam, cam_tf) = *camera;
    mix.focus = cam.focus;
    mix.right = cam_tf.right().as_vec3().with_y(0.0).normalize_or(Vec3::X);
    // Half the view's width at the focus (18° vertical field of view, widescreen).
    mix.pan_range = (cam.distance * 0.28).max(30.0);

    // Intel announcements duck the mix with the game's own preset.
    let intel_playing = voices.iter().any(|(_, p, ..)| p.queue.is_some_and(|(q, _)| bank.vo.queues.get(&q).is_some_and(|q| q.name == "Intel")));
    if let Some(preset) = bank.mixer.presets.get(INTEL_DUCK) {
        let w = mix.presets.entry(INTEL_DUCK.to_owned()).or_insert(0.0);
        let rate = if intel_playing { 1.0 / preset.attack.max(0.01) } else { -1.0 / preset.release.max(0.01) };
        *w = (*w + rate * dt).clamp(0.0, 1.0);
    }

    let mut loudest = bank.hdr.min_top;
    let mut sum = 0.0f32;
    for (e, mut p, mut tf, spatial, sink) in &mut voices {
        if let Some(owner) = p.owner {
            match owners.get(owner) {
                Ok(gt) if p.at.is_some() => p.at = Some(gt.translation()),
                Ok(_) => {}
                // Owner gone or dying: loops end.
                Err(_) if p.looping() => {
                    p.release_at.get_or_insert(now);
                }
                Err(_) => {}
            }
        }
        if p.release_at.is_some_and(|t| now >= t) {
            commands.entity(e).despawn();
            if let Some(tail) = p.tail.take() {
                let settings = PlaybackSettings::DESPAWN.with_volume(Volume::Linear(db_to_linear(p.db))).with_spatial(p.at.is_some());
                let tail_voice = Playing { scope: None, peak: p.peak, ..Playing::new(p.patch.clone(), p.at, p.group, p.gain, p.hdr, p.db) };
                commands.spawn((AudioPlayer::<PcmAudio>(tail), settings, *tf, tail_voice));
            }
            continue;
        }
        let (db, loudness) = voice_db(&bank, &mix, &p.patch, p.at, p.group, p.gain, p.hdr);
        if p.hdr == HdrMode::Window {
            loudest = loudest.max(loudness);
        }
        p.db = db;
        let volume = db_to_linear(p.db);
        sum += volume * p.peak;
        if let Some(mut s) = spatial {
            s.set_volume(Volume::Linear(volume));
        } else if let Some(mut s) = sink {
            s.set_volume(Volume::Linear(volume));
        }
        if let Some(at) = p.at {
            let x = mix.pan(at) * EAR_GAP * 0.5;
            if (tf.translation.x - x).abs() > 1e-3 {
                tf.translation.x = x;
            }
        }
    }
    // HDR window: rises to the loudest sound almost at once, falls back over the release time.
    let tau = if loudest > mix.top { 0.05 } else { bank.hdr.release_time };
    mix.top += (loudest - mix.top) * (1.0 - (-dt / tau.max(1e-3)).exp());
    mix.worst_peak = mix.worst_peak.max(sum);

    if mix.log && now >= mix.report_at {
        mix.report_at = now + 5.0;
        info!(
            "[mix] voices {} started {} top {:.1} dB, worst summed peak {:.2}{} duck {:.2}",
            voices.iter().count(),
            mix.started,
            mix.top,
            mix.worst_peak,
            if mix.worst_peak > 1.0 { " (may clip)" } else { "" },
            mix.presets.get(INTEL_DUCK).copied().unwrap_or(0.0)
        );
        mix.started = 0;
        mix.worst_peak = 0.0;
    }
}

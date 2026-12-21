//! Original game audio: `SoundWaveAsset` EBX → chunk → EA SNR/SNS ("SPS") stream → EA-XAS v1 ADPCM.
//! Every sound shipped with C&C (2013) uses EA-XAS v1, so that is the only codec implemented.
//! Containers are declarative (`binrw`, serde over EBX); only the ADPCM bitstream is hand-decoded.

use std::io::Cursor;
use std::num::NonZero;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use bevy::asset::Asset;
use bevy::audio::{AddAudioSource, ChannelCount, Decodable, Sample, SampleRate, Source};
use bevy::prelude::{App, Plugin};
use bevy::reflect::TypePath;
use binrw::{BinRead, binread};
use serde::Deserialize;

use crate::ebx::{Ebx, Ref};
use crate::fb::{Archive, Guid};

pub mod patch;
pub mod vo;
pub mod wiring;

const CODEC_EA_XAS_V1: u32 = 4;
const XAS_FRAME: usize = 0x4C;
const XAS_FRAME_SAMPLES: usize = 128;

/// EA SNR/SNS ("SPS") stream: a header block followed by data blocks and an end block.
/// Block headers are a type byte plus a 24-bit big-endian size that includes the 4 header bytes.
#[binread]
#[br(big, magic = 0x48u8)]
struct SpsHeader {
    #[br(temp, map = u24)]
    #[br(assert(size >= 12, "SPS header block too short"))]
    size: u32,
    /// version:4 codec:4 channels-1:6 sample_rate:18
    format: u32,
    /// type:2 loop:1 samples:29
    stream: u32,
    #[br(count = size - 12)]
    extra: Vec<u8>,
}

impl SpsHeader {
    fn codec(&self) -> u32 {
        (self.format >> 24) & 0x0F
    }
    fn channels(&self) -> usize {
        (((self.format >> 18) & 0x3F) + 1) as usize
    }
    fn sample_rate(&self) -> u32 {
        self.format & 0x3FFFF
    }
    fn samples(&self) -> usize {
        (self.stream & 0x1FFF_FFFF) as usize
    }
    /// Loop start in frames: present after the header words when the loop flag is set.
    fn loop_start(&self) -> Option<usize> {
        let looping = self.stream & 0x2000_0000 != 0;
        let start = self.extra.get(..4)?;
        looping.then(|| u32::from_be_bytes(start.try_into().unwrap()) as usize)
    }
}

#[binread]
#[br(big)]
enum SpsBlock {
    #[br(magic = 0x44u8)]
    Data {
        #[br(temp, map = u24)]
        #[br(assert(size >= 8, "SPS data block too short"))]
        size: u32,
        samples: u32,
        /// `ceil(samples / 128)` XAS frames per channel, channel-interleaved per frame.
        #[br(count = size - 8)]
        payload: Vec<u8>,
    },
    #[br(magic = 0x45u8)]
    End {
        #[br(temp, map = u24)]
        size: u32,
        #[br(temp, count = size.saturating_sub(4))]
        _padding: Vec<u8>,
    },
}

fn u24(b: [u8; 3]) -> u32 {
    u32::from_be_bytes([0, b[0], b[1], b[2]])
}

/// Decoded PCM for one sound variation.
#[derive(Debug, Clone)]
pub struct SoundClip {
    pub channels: u16,
    pub sample_rate: u32,
    /// Interleaved 16-bit samples.
    pub samples: Vec<i16>,
    /// Loop start in frames when the stream header requests looping.
    pub loop_start: Option<usize>,
}

impl SoundClip {
    pub fn frames(&self) -> usize {
        self.samples.len() / self.channels as usize
    }

    pub fn duration(&self) -> Duration {
        Duration::from_secs_f64(self.frames() as f64 / self.sample_rate as f64)
    }

    /// RIFF/WAVE (PCM16) bytes, e.g. for dumping to disk.
    pub fn to_wav(&self) -> Vec<u8> {
        let data_len = (self.samples.len() * 2) as u32;
        let block_align = self.channels * 2;
        let mut out = Vec::with_capacity(44 + data_len as usize);
        out.extend_from_slice(b"RIFF");
        out.extend_from_slice(&(36 + data_len).to_le_bytes());
        out.extend_from_slice(b"WAVEfmt ");
        out.extend_from_slice(&16u32.to_le_bytes());
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&self.channels.to_le_bytes());
        out.extend_from_slice(&self.sample_rate.to_le_bytes());
        out.extend_from_slice(&(self.sample_rate * block_align as u32).to_le_bytes());
        out.extend_from_slice(&block_align.to_le_bytes());
        out.extend_from_slice(&16u16.to_le_bytes());
        out.extend_from_slice(b"data");
        out.extend_from_slice(&data_len.to_le_bytes());
        for s in &self.samples {
            out.extend_from_slice(&s.to_le_bytes());
        }
        out
    }

    /// In-memory Bevy audio asset; play it with `AudioPlayer::<PcmAudio>(handle)`.
    pub fn to_audio(&self) -> PcmAudio {
        PcmAudio {
            channels: NonZero::new(self.channels).expect("channel count is at least 1"),
            sample_rate: NonZero::new(self.sample_rate).expect("sample rate is non-zero"),
            samples: self.samples.iter().map(|&s| s as f32 / 32768.0).collect(),
            loop_start: None,
        }
    }

    /// Like [`SoundClip::to_audio`], repeating from `loop_start` (frames) until stopped.
    pub fn to_looping_audio(&self) -> PcmAudio {
        PcmAudio { loop_start: Some(self.loop_start.unwrap_or(0) * self.channels as usize), ..self.to_audio() }
    }
}

/// Decodes one SNR/SNS stream starting at `data[0]`. Returns the clip and the stream's byte length.
pub fn decode_sps(data: &[u8]) -> Result<(SoundClip, usize)> {
    let mut reader = Cursor::new(data);
    let header = SpsHeader::read(&mut reader).context("SPS header")?;
    if header.codec() != CODEC_EA_XAS_V1 {
        bail!("unsupported EA audio codec {}", header.codec());
    }
    let channels = header.channels();
    let mut per_channel: Vec<Vec<i16>> = vec![Vec::with_capacity(header.samples()); channels];
    while (reader.position() as usize) < data.len() {
        match SpsBlock::read(&mut reader).context("SPS block")? {
            SpsBlock::End {} => break,
            SpsBlock::Data { samples, payload } => {
                let samples = samples as usize;
                let frames = samples.div_ceil(XAS_FRAME_SAMPLES);
                let mut frame_data = payload.chunks_exact(XAS_FRAME);
                for _ in 0..frames {
                    for ch in per_channel.iter_mut() {
                        decode_xas_frame(frame_data.next().context("SPS data block too short")?, ch);
                    }
                }
                // The last frame of a block is padded to 128 samples.
                let keep = per_channel[0].len() - (frames * XAS_FRAME_SAMPLES - samples);
                per_channel.iter_mut().for_each(|c| c.truncate(keep));
            }
        }
    }

    let frames = header.samples().min(per_channel.iter().map(Vec::len).min().unwrap_or(0));
    let mut samples = Vec::with_capacity(frames * channels);
    for i in 0..frames {
        samples.extend(per_channel.iter().map(|c| c[i]));
    }
    let clip = SoundClip { channels: channels as u16, sample_rate: header.sample_rate(), samples, loop_start: header.loop_start() };
    Ok((clip, reader.position() as usize))
}

/// EA-XAS v1: 4 groups of 32 samples. Each group has a little-endian header holding two 12-bit
/// seed samples, a predictor index and a shift; the 15 rows of nibbles are interleaved across groups.
/// Bit-exact with vgmstream's decoder.
fn decode_xas_frame(frame: &[u8], out: &mut Vec<i16>) {
    const COEFS: [(i32, i32); 4] = [(0, 0), (240, 0), (460, -208), (392, -220)];
    for group in 0..4 {
        let header = u32::from_le_bytes(frame[group * 4..group * 4 + 4].try_into().unwrap());
        let (c1, c2) = COEFS[(header & 0x03) as usize];
        let mut hist2 = (header & 0xFFF0) as u16 as i16 as i32;
        let mut hist1 = ((header >> 16) & 0xFFF0) as u16 as i16 as i32;
        let shift = 8 + ((header >> 16) & 0x0F);
        out.push(hist2 as i16);
        out.push(hist1 as i16);
        for row in 0..15 {
            let byte = frame[16 + row * 4 + group];
            for nibble in [byte >> 4, byte & 0x0F] {
                let residual = (((nibble as u32) << 28) as i32) >> shift;
                // Truncating division (not an arithmetic shift) matches the reference output.
                let sample = ((residual + hist1 * c1 + hist2 * c2) / 256).clamp(-32768, 32767);
                out.push(sample as i16);
                hist2 = hist1;
                hist1 = sample;
            }
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct SoundWaveAsset {
    chunks: Vec<SoundDataChunk>,
    variations: Vec<Ref>,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct SoundDataChunk {
    chunk_id: Guid,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct SoundWaveVariation {
    chunk_index: usize,
    segments: Vec<SoundWaveVariationSegment>,
    /// Segments played repeatedly by looping sounds; out of range means "no loop".
    #[serde(default = "no_segment")]
    first_loop_segment_index: i64,
    #[serde(default = "no_segment")]
    last_loop_segment_index: i64,
}

fn no_segment() -> i64 {
    -1
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct SoundWaveVariationSegment {
    /// Byte offset of this segment's SPS stream within the chunk.
    samples_offset: usize,
}

/// Where one variation's audio lives: its chunk and the SPS stream offsets of its segments.
#[derive(Debug, Clone)]
pub struct Variation {
    pub chunk: Guid,
    pub segments: Vec<usize>,
    /// Inclusive segment range a looping sound repeats; segments before it are the intro and
    /// segments after it the tail played when the loop stops.
    pub loop_segments: Option<(usize, usize)>,
}

/// A looping sound: intro and loop body as one clip whose `loop_start` marks the body, plus the tail.
pub struct LoopingClip {
    pub body: SoundClip,
    pub tail: Option<SoundClip>,
}

/// The variations of a `SoundWaveAsset` whose chunks ship with the game
/// (other languages' voice-over chunks are absent).
pub fn variations(archive: &Archive, ebx_name: &str) -> Result<Vec<Variation>> {
    Ok(wave_layout(archive, ebx_name)?
        .into_iter()
        .filter(|(chunk, ..)| archive.has_chunk(chunk))
        .map(|(chunk, segments, loop_segments)| Variation { chunk, segments, loop_segments })
        .collect())
}

fn decode_segments(data: &[u8], offsets: &[usize]) -> Result<Option<SoundClip>> {
    let mut clip: Option<SoundClip> = None;
    for &offset in offsets {
        let (part, _) = decode_sps(data.get(offset..).context("segment offset out of range")?).with_context(|| format!("segment at {offset:#x}"))?;
        match &mut clip {
            Some(c) => c.samples.extend_from_slice(&part.samples),
            None => clip = Some(part),
        }
    }
    Ok(clip)
}

/// Decodes a variation for looping playback. Without loop segments the whole sound loops.
pub fn decode_looping(archive: &Archive, variation: &Variation) -> Result<LoopingClip> {
    let data = archive.read_chunk(&variation.chunk)?;
    let (first, last) = variation.loop_segments.unwrap_or((0, variation.segments.len().saturating_sub(1)));
    let intro = decode_segments(&data, &variation.segments[..first])?;
    let body = decode_segments(&data, &variation.segments[first..=last])?.context("loop has no segments")?;
    let tail = decode_segments(&data, &variation.segments[last + 1..])?;
    let mut clip = match intro {
        Some(mut intro) => {
            let start = intro.frames();
            intro.samples.extend_from_slice(&body.samples);
            intro.loop_start = Some(start);
            intro
        }
        None => SoundClip { loop_start: Some(0), ..body },
    };
    clip.loop_start.get_or_insert(0);
    Ok(LoopingClip { body: clip, tail })
}

/// Decodes one variation; its segments are concatenated.
pub fn decode_variation(archive: &Archive, variation: &Variation) -> Result<SoundClip> {
    let data = archive.read_chunk(&variation.chunk)?;
    decode_segments(&data, &variation.segments)?.context("variation has no segments")
}

type Layout = (Guid, Vec<usize>, Option<(usize, usize)>);

fn wave_layout(archive: &Archive, ebx_name: &str) -> Result<Vec<Layout>> {
    let asset = Ebx::parse(&archive.read_ebx(ebx_name)?).with_context(|| format!("parsing {ebx_name}"))?;
    let wave: SoundWaveAsset = asset.read_first("SoundWaveAsset").with_context(|| format!("{ebx_name} is not a SoundWaveAsset"))??;
    wave.variations
        .iter()
        .map(|r| {
            let v: SoundWaveVariation = asset.read_ref(r).context("variation is not in this file")??;
            let chunk = wave.chunks.get(v.chunk_index).context("variation chunk index out of range")?;
            let segments: Vec<usize> = v.segments.iter().map(|s| s.samples_offset).collect();
            let (first, last) = (v.first_loop_segment_index, v.last_loop_segment_index);
            let loop_segments = (0 <= first && first <= last && (last as usize) < segments.len()).then_some((first as usize, last as usize));
            Ok((chunk.chunk_id, segments, loop_segments))
        })
        .collect()
}

/// Decodes every variation of a `SoundWaveAsset` whose chunk ships with the game
/// (other languages' voice-over chunks are absent). Segments of a variation are concatenated.
pub fn load_sound(archive: &Archive, ebx_name: &str) -> Result<Vec<SoundClip>> {
    let mut chunks: std::collections::HashMap<Guid, Vec<u8>> = Default::default();
    let mut clips = Vec::new();
    for (chunk_id, segments, _) in wave_layout(archive, ebx_name)? {
        if !archive.has_chunk(&chunk_id) {
            continue;
        }
        let data = match chunks.entry(chunk_id) {
            std::collections::hash_map::Entry::Occupied(e) => e.into_mut(),
            std::collections::hash_map::Entry::Vacant(e) => e.insert(archive.read_chunk(&chunk_id)?),
        };
        let mut clip: Option<SoundClip> = None;
        for offset in segments {
            let (part, _) = decode_sps(data.get(offset..).context("segment offset out of range")?)
                .with_context(|| format!("{ebx_name}: segment at {offset:#x}"))?;
            match &mut clip {
                Some(c) => c.samples.extend_from_slice(&part.samples),
                None => clip = Some(part),
            }
        }
        clips.extend(clip);
    }
    Ok(clips)
}

/// Names of all sound assets that hold waveform data (by Frostbite convention under a `waves/` folder).
pub fn wave_asset_names(archive: &Archive) -> Vec<String> {
    let mut names: Vec<String> = archive.ebx.keys().filter(|n| n.starts_with("sound/") && n.contains("/waves/")).cloned().collect();
    names.sort();
    names
}

/// Decoded PCM that Bevy can play: `AudioPlayer::<PcmAudio>(handle)`. Needs [`GameAudioPlugin`].
#[derive(Asset, TypePath, Clone)]
pub struct PcmAudio {
    channels: ChannelCount,
    sample_rate: SampleRate,
    samples: Arc<[f32]>,
    /// Interleaved sample index playback jumps back to at the end; `None` plays once.
    loop_start: Option<usize>,
}

pub struct PcmDecoder {
    audio: PcmAudio,
    pos: usize,
}

impl Iterator for PcmDecoder {
    type Item = Sample;

    fn next(&mut self) -> Option<Sample> {
        if self.pos >= self.audio.samples.len()
            && let Some(start) = self.audio.loop_start.filter(|&s| s < self.audio.samples.len())
        {
            self.pos = start;
        }
        let s = self.audio.samples.get(self.pos).copied();
        self.pos += 1;
        s
    }
}

impl Source for PcmDecoder {
    fn current_span_len(&self) -> Option<usize> {
        // A looping sound's span runs to the loop point, then restarts there.
        let remaining = self.audio.samples.len().saturating_sub(self.pos);
        Some(if remaining == 0 { self.audio.samples.len() - self.audio.loop_start.unwrap_or(0) } else { remaining })
    }

    fn channels(&self) -> ChannelCount {
        self.audio.channels
    }

    fn sample_rate(&self) -> SampleRate {
        self.audio.sample_rate
    }

    fn total_duration(&self) -> Option<Duration> {
        if self.audio.loop_start.is_some() {
            return None;
        }
        let frames = self.audio.samples.len() / self.audio.channels.get() as usize;
        Some(Duration::from_secs_f64(frames as f64 / self.audio.sample_rate.get() as f64))
    }
}

impl Decodable for PcmAudio {
    type Decoder = PcmDecoder;

    fn decoder(&self) -> PcmDecoder {
        PcmDecoder { audio: self.clone(), pos: 0 }
    }
}

/// Registers [`PcmAudio`] as a playable audio source. Without Bevy's `AudioPlugin` (headless
/// runs open no audio device) it is only an asset type, so sound systems run but play nothing.
pub struct GameAudioPlugin;

impl Plugin for GameAudioPlugin {
    fn build(&self, app: &mut App) {
        if app.is_plugin_added::<bevy::audio::AudioPlugin>() {
            app.add_audio_source::<PcmAudio>();
        } else {
            bevy::asset::AssetApp::init_asset::<PcmAudio>(app);
        }
    }
}

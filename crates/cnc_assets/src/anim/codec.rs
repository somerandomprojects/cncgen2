//! Decoders for ANT animation clips: `VBR ` (8-key DCT blocks with per-coefficient bit widths)
//! and `RAW ` (plain float keys). Output is one value per key for every channel, in the clip's
//! channel order: rotations, then vectors, then scalars.
//!
//! VBR layout, as decoded by `ANT_Vbr_DecompressBlock` in the game executable:
//! `Data = KeyTimes | ConstIndices | ConstChanMap | VectorOffsets | FloatOffsets | Descriptors | Blocks`.
//! - Key times and the channel map are run lengths: alternating key/gap frame runs, and
//!   alternating animated/constant channel runs, both starting with the former.
//! - Constants index `ConstantPalette`, normalised into the channel kind's [min, max] window.
//! - Each animated component has a 32-bit descriptor: eight 4-bit widths, one per DCT coefficient.
//! - A block is 3 dequantisation bytes followed by a bitstream stored byte-reversed. Per component:
//!   a presence bit for each coefficient with a width, a sign bit for each present one, then the
//!   magnitudes. Coefficients go through an inverse DCT into 8 keys around 0.5, then the kind's window.

use anyhow::{Context, Result, bail, ensure};
use serde::Deserialize;

/// `VbrAnimationAsset` as stored in the GD package.
#[derive(Deserialize, Debug, Clone)]
#[serde(rename_all = "PascalCase")]
pub struct VbrAnimation {
    #[serde(rename = "__name")]
    pub name: String,
    #[serde(rename = "ChannelToDofAsset")]
    pub channel_to_dof: u32,
    pub end_frame: u16,
    pub additive: bool,
    pub quat_min: f32,
    pub traj_min: f32,
    pub vec3_min: f32,
    pub float_min: f32,
    pub quat_max: f32,
    pub traj_max: f32,
    pub vec3_max: f32,
    pub float_max: f32,
    pub dct: f32,
    pub quaternion_count: u16,
    pub vector3_count: u16,
    pub float_count: u16,
    pub const_quaternion_count: u16,
    pub const_vector3_count: u16,
    pub const_float_count: u16,
    pub key_time_size: u16,
    pub num_keys: u16,
    pub const_chan_map_size: u16,
    pub vector_offset_size: u16,
    pub float_offset_size: u16,
    pub constant_palette: Vec<f32>,
    pub frame_block_sizes: Vec<u16>,
    pub data: Vec<u8>,
}

/// `RawAnimationAsset`: every key stores every channel.
#[derive(Deserialize, Debug, Clone)]
#[serde(rename_all = "PascalCase")]
pub struct RawAnimation {
    #[serde(rename = "__name")]
    pub name: String,
    #[serde(rename = "ChannelToDofAsset")]
    pub channel_to_dof: u32,
    pub end_frame: u16,
    pub additive: bool,
    pub key_times: Vec<i16>,
    pub data: Vec<f32>,
    pub float_count: u32,
    pub vec3_count: u32,
    pub quat_count: u32,
    pub num_keys: u32,
}

/// Decoded keys. `rotations[c][k]` is channel `c` at key `k`, as stored (Frostbite space, xyzw).
#[derive(Debug, Clone, Default)]
pub struct Keys {
    /// Frame of each key, ascending.
    pub frames: Vec<u32>,
    /// `EndFrame + 1`.
    pub frame_count: u32,
    pub rotations: Vec<Vec<[f32; 4]>>,
    pub vectors: Vec<Vec<[f32; 3]>>,
    pub scalars: Vec<Vec<f32>>,
    pub additive: bool,
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Quat,
    Traj,
    Vec3,
    Float,
}

struct Window {
    min: [f32; 4],
    max: [f32; 4],
}

impl Window {
    fn of(a: &VbrAnimation) -> Window {
        Window { min: [a.quat_min, a.traj_min, a.vec3_min, a.float_min], max: [a.quat_max, a.traj_max, a.vec3_max, a.float_max] }
    }

    fn map(&self, kind: Kind, normalised: f32) -> f32 {
        let k = kind as usize;
        self.min[k] + normalised * (self.max[k] - self.min[k])
    }
}

/// Alternating run lengths: even entries are "on" runs, odd entries are "off" runs.
fn runs(bytes: &[u8]) -> impl Iterator<Item = (bool, usize)> + '_ {
    bytes.iter().enumerate().map(|(i, &n)| (i % 2 == 0, n as usize))
}

fn key_frames(times: &[u8], num_keys: usize) -> Vec<u32> {
    if times.is_empty() {
        return (0..num_keys as u32).collect();
    }
    let mut frames = Vec::with_capacity(num_keys);
    let mut frame = 0u32;
    for (is_key, n) in runs(times) {
        if is_key {
            frames.extend(frame..frame + n as u32);
        }
        frame += n as u32;
    }
    frames
}

/// The game's 8x8 inverse-DCT table: 0.25·cos(π(2k+1)j/16), DC halved. Lanes 1..3 carry a sign
/// flip at [4][6] that the shipped decoder applies, so it is reproduced.
fn basis(lane: usize, key: usize, coef: usize) -> f32 {
    let v = 0.25 * (std::f32::consts::PI * (2 * key + 1) as f32 * coef as f32 / 16.0).cos();
    let v = if coef == 0 { v * 0.5 } else { v };
    if lane > 0 && key == 4 && coef == 6 { -v } else { v }
}

/// Per-coefficient quantisation steps from one block header byte.
fn steps(byte: u8, dct: f32) -> [f32; 8] {
    let scale = (byte as f32 + 1.0) * 0.2 * dct;
    std::array::from_fn(|j| (((j + 2) as f32).ln() * scale + 1.0) * dct / 32768.0)
}

struct BitReader<'a> {
    bytes: &'a [u8],
    bit: usize,
}

impl BitReader<'_> {
    fn read(&mut self, n: u32) -> Result<u32> {
        let mut v = 0;
        for i in 0..n as usize {
            let at = self.bit + i;
            let byte = *self.bytes.get(at >> 3).context("VBR block bitstream overrun")?;
            v |= (((byte >> (at & 7)) & 1) as u32) << i;
        }
        self.bit += n as usize;
        Ok(v)
    }
}

/// Decodes one block into `[key][slot]` normalised-then-windowed values, `slot` indexing the padded
/// row layout (quaternions and vectors take 4 slots each, scalars are packed 4 per group).
fn decode_block(a: &VbrAnimation, window: &Window, block: &[u8], descriptors: &[u32]) -> Result<Vec<[f32; 8]>> {
    ensure!(block.len() >= 3, "VBR block too short");
    let (q, v) = (a.quaternion_count as usize, a.vector3_count as usize);
    let total = descriptors.len();
    let groups = q + v + (total - q * 4 - v * 3).div_ceil(4);
    // The payload is stored byte-reversed relative to the decoder's read order.
    let payload: Vec<u8> = block[3..].iter().rev().copied().collect();
    let mut bits = BitReader { bytes: &payload, bit: 0 };
    let mut coefs = vec![[[0i32; 4]; 8]; groups];
    for (c, &d) in descriptors.iter().enumerate() {
        let slot = if c < q * 4 {
            c
        } else if c < q * 4 + v * 3 {
            q * 4 + (c - q * 4) / 3 * 4 + (c - q * 4) % 3
        } else {
            c + v
        };
        let width: [u32; 8] = std::array::from_fn(|j| (d >> (4 * j)) & 15);
        let mut present = [false; 8];
        for j in 0..8 {
            present[j] = width[j] > 0 && bits.read(1)? == 1;
        }
        let mut positive = [false; 8];
        for j in 0..8 {
            positive[j] = present[j] && bits.read(1)? == 1;
        }
        for j in 0..8 {
            if present[j] {
                let m = bits.read(width[j])? as i32;
                coefs[slot / 4][j][slot % 4] = if positive[j] { m } else { -m };
            }
        }
    }
    let tables = [steps(block[0], a.dct), steps(block[1], a.dct), steps(block[2], a.dct)];
    let mut out = vec![[0f32; 8]; groups * 4];
    for (g, coef) in coefs.iter().enumerate() {
        // Rotations use header byte 0; the first vector group byte 1; the second mixes 1 and 2.
        let (step_of_lane, kind): (fn(usize) -> usize, Kind) = if g < q {
            (|_| 0, Kind::Quat)
        } else if g == q {
            (|_| 1, if v > 0 { Kind::Traj } else { Kind::Float })
        } else if g == q + 1 {
            (|lane| if lane == 0 { 1 } else { 2 }, if g < q + v { Kind::Vec3 } else { Kind::Float })
        } else {
            (|_| 2, if g < q + v { Kind::Vec3 } else { Kind::Float })
        };
        for lane in 0..4 {
            let step = &tables[step_of_lane(lane)];
            for (key, slot) in out[g * 4 + lane].iter_mut().enumerate() {
                let n: f32 = (0..8).map(|j| coef[j][lane] as f32 * step[j] * basis(lane, key, j)).sum::<f32>() + 0.5;
                *slot = window.map(kind, n);
            }
        }
    }
    Ok(out)
}

pub fn decode_vbr(a: &VbrAnimation) -> Result<Keys> {
    let (q, v, f) = (a.quaternion_count as usize, a.vector3_count as usize, a.float_count as usize);
    let (cq, cv, cf) = (a.const_quaternion_count as usize, a.const_vector3_count as usize, a.const_float_count as usize);
    ensure!(a.vector_offset_size == 0 && a.float_offset_size == 0, "{}: VBR offset tables are not supported", a.name);
    let d = &a.data;
    let const_at = a.key_time_size as usize;
    let map_at = const_at + cq * 4 + cv * 3 + cf;
    let desc_at = map_at + a.const_chan_map_size as usize + a.vector_offset_size as usize + a.float_offset_size as usize;
    let animated = q * 4 + v * 3 + f;
    let blocks_at = desc_at + animated * 4;
    let block_bytes: usize = a.frame_block_sizes.iter().map(|&s| s as usize).sum();
    ensure!(blocks_at + block_bytes == d.len(), "{}: VBR sections don't add up", a.name);

    let num_keys = a.num_keys as usize;
    let frames = key_frames(&d[..a.key_time_size as usize], num_keys);
    ensure!(frames.len() == num_keys, "{}: key times give {} keys, expected {num_keys}", a.name, frames.len());
    let window = Window::of(a);

    // Animated rows for every key.
    let descriptors: Vec<u32> = d[desc_at..blocks_at].chunks_exact(4).map(|c| u32::from_le_bytes(c.try_into().unwrap())).collect();
    let mut rows: Vec<Vec<[f32; 8]>> = Vec::new();
    let mut at = blocks_at;
    for &size in &a.frame_block_sizes {
        rows.push(if animated > 0 { decode_block(a, &window, &d[at..at + size as usize], &descriptors)? } else { Vec::new() });
        at += size as usize;
    }
    let value = |slot: usize, key: usize| -> f32 {
        // The last block holds the final 8 keys, overlapping the one before it.
        let aligned = num_keys - num_keys % 8;
        let (block, row) = if key >= aligned && key > 7 { (key >> 3, key + 8 - num_keys) } else { (key >> 3, key & 7) };
        rows[block][slot][row]
    };

    // Constants, in payload order: quaternion xyzw, vector xyz, scalars.
    let palette = |i: usize, kind: Kind| -> Result<f32> {
        let p = *a.constant_palette.get(d[const_at + i] as usize).context("constant palette index out of range")?;
        Ok(window.map(kind, p))
    };

    // Which channels are animated, in channel order (rotations, vectors, scalars).
    let channels = q + v + f + cq + cv + cf;
    let mut is_animated = Vec::with_capacity(channels);
    let map = &d[map_at..map_at + a.const_chan_map_size as usize];
    if map.is_empty() {
        is_animated.resize(channels, q + v + f > 0);
    } else {
        for (on, n) in runs(map) {
            is_animated.extend(std::iter::repeat_n(on, n));
        }
    }
    ensure!(is_animated.len() == channels, "{}: channel map covers {} of {channels} channels", a.name, is_animated.len());

    let mut keys = Keys { frames, frame_count: a.end_frame as u32 + 1, additive: a.additive, ..Keys::default() };
    let (mut next_anim, mut next_const) = ([0usize; 3], [0usize; 3]);
    for (ch, &anim) in is_animated.iter().enumerate() {
        let kind = if ch < q + cq {
            0
        } else if ch < q + cq + v + cv {
            1
        } else {
            2
        };
        let i = if anim { &mut next_anim[kind] } else { &mut next_const[kind] };
        let n = *i;
        *i += 1;
        match (kind, anim) {
            (0, true) => keys.rotations.push((0..num_keys).map(|k| std::array::from_fn(|l| value(n * 4 + l, k))).collect()),
            (0, false) => {
                let c: [f32; 4] =
                    [palette(n * 4, Kind::Quat)?, palette(n * 4 + 1, Kind::Quat)?, palette(n * 4 + 2, Kind::Quat)?, palette(n * 4 + 3, Kind::Quat)?];
                keys.rotations.push(vec![c; num_keys]);
            }
            (1, true) => keys.vectors.push((0..num_keys).map(|k| std::array::from_fn(|l| value((q + n) * 4 + l, k))).collect()),
            (1, false) => {
                let at = cq * 4 + n * 3;
                let c = [palette(at, Kind::Vec3)?, palette(at + 1, Kind::Vec3)?, palette(at + 2, Kind::Vec3)?];
                keys.vectors.push(vec![c; num_keys]);
            }
            (_, true) => keys.scalars.push((0..num_keys).map(|k| value((q + v) * 4 + n, k)).collect()),
            (_, false) => keys.scalars.push(vec![palette(cq * 4 + cv * 3 + n, Kind::Float)?; num_keys]),
        }
    }
    Ok(keys)
}

pub fn decode_raw(a: &RawAnimation) -> Result<Keys> {
    let (q, v, f, n) = (a.quat_count as usize, a.vec3_count as usize, a.float_count as usize, a.num_keys as usize);
    let stride = q * 4 + v * 4 + f.div_ceil(4) * 4;
    ensure!(a.data.len() == stride * n && a.key_times.len() == n, "{}: raw clip sizes don't match", a.name);
    let key = |k: usize| &a.data[k * stride..(k + 1) * stride];
    let mut keys = Keys {
        frames: a.key_times.iter().map(|&t| t.max(0) as u32).collect(),
        frame_count: a.end_frame as u32 + 1,
        additive: a.additive,
        ..Keys::default()
    };
    for c in 0..q {
        keys.rotations.push((0..n).map(|k| std::array::from_fn(|l| key(k)[c * 4 + l])).collect());
    }
    for c in 0..v {
        keys.vectors.push((0..n).map(|k| std::array::from_fn(|l| key(k)[q * 4 + c * 4 + l])).collect());
    }
    for c in 0..f {
        keys.scalars.push((0..n).map(|k| key(k)[q * 4 + v * 4 + c]).collect());
    }
    if keys.frames.windows(2).any(|w| w[0] > w[1]) {
        bail!("{}: raw key times are not ascending", a.name);
    }
    Ok(keys)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_time_runs_alternate_keys_and_gaps() {
        // Keys at frame 0, gap of 7 frames, key at frame 8.
        assert_eq!(key_frames(&[1, 7, 1], 2), vec![0, 8]);
        assert_eq!(key_frames(&[], 3), vec![0, 1, 2]);
    }

    #[test]
    fn dc_only_block_is_flat_at_half_plus_dc() {
        // A coefficient row with only DC gives the same value for all 8 keys.
        let dc: f32 = (0..8).map(|k| basis(0, k, 0)).sum::<f32>() / 8.0;
        assert!((dc - 0.125).abs() < 1e-6);
        let ac: f32 = (0..8).map(|k| basis(0, k, 3)).sum();
        assert!(ac.abs() < 1e-5);
    }

    #[test]
    fn bits_are_read_lsb_first() {
        let bytes = [0b1010_0110u8, 0x01];
        let mut r = BitReader { bytes: &bytes, bit: 0 };
        assert_eq!(r.read(1).unwrap(), 0);
        assert_eq!(r.read(3).unwrap(), 0b011);
        assert_eq!(r.read(5).unwrap(), 0b1_1010);
        assert!(r.read(8).is_err());
    }
}

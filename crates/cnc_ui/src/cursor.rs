//! Windows cursors from `UTFWinAssets/cursors`: animated `.ani` (RIFF `ACON`) files whose frames
//! are `.cur` icons, and plain `.cur` files (two of the game's `.ani` files are really `.cur`).
//! Frames are DIBs: 32-bit BGRA, 24-bit BGR or palettised, the last two masked by the AND bitmap.

use anyhow::{Context, Result, bail, ensure};

/// One decoded cursor frame: top-down RGBA8 pixels and the hotspot.
#[derive(Debug, Clone, PartialEq)]
pub struct CursorImage {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
    pub hotspot: (u16, u16),
}

/// A cursor's frames and the order and time each step of its loop shows one of them.
#[derive(Debug, Clone, PartialEq)]
pub struct AnimatedCursor {
    pub frames: Vec<CursorImage>,
    /// `(frame index, jiffies)`; a jiffy is 1/60 s. Empty or zero-length for a still cursor.
    pub steps: Vec<(usize, u32)>,
}

/// Seconds per jiffy, the `.ani` time unit.
pub const JIFFY: f32 = 1.0 / 60.0;

impl AnimatedCursor {
    /// The frame shown `seconds` after the cursor appeared; the sequence loops.
    pub fn frame_at(&self, seconds: f32) -> usize {
        let total: u32 = self.steps.iter().map(|s| s.1).sum();
        if total == 0 {
            return self.steps.first().map_or(0, |s| s.0);
        }
        let mut t = ((seconds.max(0.0) / JIFFY) as u64 % total as u64) as u32;
        for &(frame, jiffies) in &self.steps {
            if t < jiffies {
                return frame;
            }
            t -= jiffies;
        }
        self.steps[0].0
    }
}

/// Decodes the first frame of an `.ani` or `.cur` file.
pub fn decode(bytes: &[u8]) -> Result<CursorImage> {
    let mut cursor = decode_animated(bytes)?;
    Ok(cursor.frames.swap_remove(0))
}

/// Decodes every frame of an `.ani` with its step sequence and rates, or a `.cur` as one still frame.
pub fn decode_animated(bytes: &[u8]) -> Result<AnimatedCursor> {
    if !bytes.starts_with(b"RIFF") {
        return Ok(AnimatedCursor { frames: vec![decode_cur(bytes)?], steps: vec![(0, 0)] });
    }
    ensure!(bytes.get(8..12) == Some(b"ACON"), "not an animated cursor");
    let (mut header, mut rates, mut sequence, mut frames) = (None, None, None, Vec::new());
    for (id, body) in chunks(bytes, 12)? {
        match id {
            b"anih" => header = Some((u32_at(body, 4)? as usize, u32_at(body, 8)? as usize, u32_at(body, 28)?)),
            b"rate" => rates = Some(body.chunks_exact(4).map(|c| u32::from_le_bytes(c.try_into().unwrap())).collect::<Vec<_>>()),
            b"seq " => sequence = Some(body.chunks_exact(4).map(|c| u32::from_le_bytes(c.try_into().unwrap()) as usize).collect::<Vec<_>>()),
            b"LIST" if body.starts_with(b"fram") => {
                for (id, icon) in chunks(body, 4)? {
                    if id == b"icon" {
                        frames.push(decode_cur(icon)?);
                    }
                }
            }
            _ => {}
        }
    }
    ensure!(!frames.is_empty(), "animated cursor has no frames");
    let (_, step_count, display_rate) = header.context("animated cursor has no header")?;
    let order = sequence.unwrap_or_else(|| (0..frames.len()).collect());
    let steps = (0..step_count.max(1).min(order.len()))
        .map(|i| {
            let frame = order[i];
            ensure!(frame < frames.len(), "cursor step {i} shows frame {frame} of {}", frames.len());
            Ok((frame, rates.as_ref().and_then(|r| r.get(i).copied()).unwrap_or(display_rate)))
        })
        .collect::<Result<_>>()?;
    Ok(AnimatedCursor { frames, steps })
}

/// The `(id, body)` RIFF chunks from `at` to the end of `b`.
fn chunks(b: &[u8], mut at: usize) -> Result<Vec<(&[u8], &[u8])>> {
    let mut out = Vec::new();
    while at + 8 <= b.len() {
        let size = u32_at(b, at + 4)? as usize;
        let body = b.get(at + 8..at + 8 + size).context("truncated cursor chunk")?;
        out.push((&b[at..at + 4], body));
        at += 8 + size + (size & 1);
    }
    Ok(out)
}

fn u16_at(b: &[u8], at: usize) -> Result<u16> {
    Ok(u16::from_le_bytes(b.get(at..at + 2).context("truncated cursor")?.try_into()?))
}

fn u32_at(b: &[u8], at: usize) -> Result<u32> {
    Ok(u32::from_le_bytes(b.get(at..at + 4).context("truncated cursor")?.try_into()?))
}

/// The first image of an ICO/CUR directory.
fn decode_cur(b: &[u8]) -> Result<CursorImage> {
    ensure!(u16_at(b, 0)? == 0 && matches!(u16_at(b, 2)?, 1 | 2), "not an icon or cursor");
    ensure!(u16_at(b, 4)? > 0, "empty cursor");
    let hotspot = (u16_at(b, 10)?, u16_at(b, 12)?);
    let size = u32_at(b, 14)? as usize;
    let offset = u32_at(b, 18)? as usize;
    let image = b.get(offset..offset + size).context("truncated cursor image")?;
    if image.starts_with(b"\x89PNG") {
        bail!("PNG cursor frames are not supported");
    }
    decode_dib(image, hotspot)
}

/// A `BITMAPINFOHEADER` image, bottom-up, its height doubled for the AND mask that follows the
/// colour rows. 32-bit rows are BGRA; 24-bit rows BGR; 1-, 4- and 8-bit rows index a BGRX
/// palette. All but 32-bit take their transparency from the mask (set bits are transparent).
/// Rows are padded to 4 bytes.
fn decode_dib(b: &[u8], hotspot: (u16, u16)) -> Result<CursorImage> {
    let header = u32_at(b, 0)? as usize;
    let width = u32_at(b, 4)? as usize;
    let height = u32_at(b, 8)? as usize / 2;
    let bits = u16_at(b, 14)? as usize;
    ensure!(matches!(bits, 1 | 4 | 8 | 24 | 32), "{bits}-bit cursors are not supported");
    let colours = match u32_at(b, 32)? as usize {
        0 if bits <= 8 => 1 << bits,
        n if bits <= 8 => n,
        _ => 0,
    };
    let palette = b.get(header..header + colours * 4).context("truncated cursor palette")?;
    let stride = |bits: usize| (width * bits).div_ceil(32) * 4;
    let pixels_at = header + palette.len();
    let pixels = b.get(pixels_at..pixels_at + stride(bits) * height).context("truncated cursor pixels")?;
    let mask_at = pixels_at + pixels.len();
    let mask = b.get(mask_at..mask_at + stride(1) * height);
    let mut rgba = Vec::with_capacity(width * height * 4);
    for y in (0..height).rev() {
        let row = &pixels[y * stride(bits)..(y + 1) * stride(bits)];
        for x in 0..width {
            if bits == 32 {
                let px = &row[x * 4..x * 4 + 4];
                rgba.extend_from_slice(&[px[2], px[1], px[0], px[3]]);
                continue;
            }
            let transparent = mask.is_some_and(|m| m[y * stride(1) + x / 8] & (0x80 >> (x % 8)) != 0);
            let alpha = if transparent { 0 } else { 255 };
            if bits == 24 {
                let px = &row[x * 3..x * 3 + 3];
                rgba.extend_from_slice(&[px[2], px[1], px[0], alpha]);
                continue;
            }
            let bit = x * bits;
            let index = (row[bit / 8] >> (8 - bits - bit % 8)) & ((1 << bits) - 1) as u8;
            let c = palette.get(index as usize * 4..index as usize * 4 + 4).context("cursor colour outside its palette")?;
            rgba.extend_from_slice(&[c[2], c[1], c[0], alpha]);
        }
    }
    Ok(CursorImage { width: width as u32, height: height as u32, rgba, hotspot })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dib_header(width: u32, height: u32, bits: u16, colours: u32) -> Vec<u8> {
        let mut dib = Vec::new();
        dib.extend_from_slice(&40u32.to_le_bytes());
        dib.extend_from_slice(&width.to_le_bytes());
        dib.extend_from_slice(&(height * 2).to_le_bytes());
        dib.extend_from_slice(&1u16.to_le_bytes());
        dib.extend_from_slice(&bits.to_le_bytes());
        dib.extend_from_slice(&[0; 16]);
        dib.extend_from_slice(&colours.to_le_bytes());
        dib.extend_from_slice(&[0; 4]);
        dib
    }

    /// A `.cur` directory around one DIB, with the hotspot.
    fn cur_of(dib: &[u8], hotspot: (u16, u16)) -> Vec<u8> {
        let mut cur = Vec::new();
        cur.extend_from_slice(&[0, 0, 2, 0, 1, 0]);
        cur.extend_from_slice(&[2, 1, 0, 0]);
        cur.extend_from_slice(&hotspot.0.to_le_bytes());
        cur.extend_from_slice(&hotspot.1.to_le_bytes());
        cur.extend_from_slice(&(dib.len() as u32).to_le_bytes());
        cur.extend_from_slice(&22u32.to_le_bytes());
        cur.extend_from_slice(dib);
        cur
    }

    /// A 2×1 cursor: left pixel opaque red, right half-transparent blue (BGRA in the DIB),
    /// hotspot (1, 0), as a `.cur` directory per the ICO/CUR and BMP formats.
    fn cur() -> Vec<u8> {
        let mut dib = dib_header(2, 1, 32, 0);
        dib.extend_from_slice(&[0, 0, 255, 255, 255, 0, 0, 128]);
        dib.extend_from_slice(&[0; 4]); // AND mask row
        cur_of(&dib, (1, 0))
    }

    /// A 1×1 32-bit cursor of one grey level, to tell frames apart.
    fn grey(level: u8) -> Vec<u8> {
        let mut dib = dib_header(1, 1, 32, 0);
        dib.extend_from_slice(&[level, level, level, 255]);
        dib.extend_from_slice(&[0; 4]);
        cur_of(&dib, (0, 0))
    }

    fn chunk(id: &[u8], body: &[u8]) -> Vec<u8> {
        let mut c = id.to_vec();
        c.extend_from_slice(&(body.len() as u32).to_le_bytes());
        c.extend_from_slice(body);
        if body.len() % 2 == 1 {
            c.push(0);
        }
        c
    }

    fn words(values: &[u32]) -> Vec<u8> {
        values.iter().flat_map(|v| v.to_le_bytes()).collect()
    }

    /// An `ACON` RIFF: `anih` (36 bytes: size, frames, steps, cx, cy, bit count, planes,
    /// display rate in jiffies, flags), optional `rate` and `seq ` chunks, and the icon frames.
    fn ani(frames: &[Vec<u8>], steps: u32, display_rate: u32, rate: Option<&[u32]>, seq: Option<&[u32]>) -> Vec<u8> {
        let flags = 1 | if seq.is_some() { 2 } else { 0 };
        let mut body = b"ACON".to_vec();
        body.extend(chunk(b"anih", &words(&[36, frames.len() as u32, steps, 0, 0, 0, 0, display_rate, flags])));
        if let Some(rate) = rate {
            body.extend(chunk(b"rate", &words(rate)));
        }
        if let Some(seq) = seq {
            body.extend(chunk(b"seq ", &words(seq)));
        }
        let mut fram = b"fram".to_vec();
        for f in frames {
            fram.extend(chunk(b"icon", f));
        }
        body.extend(chunk(b"LIST", &fram));
        chunk(b"RIFF", &body)
    }

    #[test]
    fn decodes_a_32_bit_cursor_top_down_as_rgba() {
        let image = decode(&cur()).unwrap();
        assert_eq!((image.width, image.height, image.hotspot), (2, 1, (1, 0)));
        assert_eq!(image.rgba, [255, 0, 0, 255, 0, 0, 255, 128]);
    }

    #[test]
    fn palettised_cursors_take_transparency_from_the_and_mask() {
        // 3×1, 8-bit: palette [black, green]; pixels 1, 0, 1; mask bits 0, 1, 0 (middle transparent).
        let mut dib = dib_header(3, 1, 8, 2);
        dib.extend_from_slice(&[0, 0, 0, 0, 0, 255, 0, 0]);
        dib.extend_from_slice(&[1, 0, 1, 0]); // padded to 4 bytes
        dib.extend_from_slice(&[0b0100_0000, 0, 0, 0]);
        let image = decode_dib(&dib, (0, 0)).unwrap();
        assert_eq!(image.rgba, [0, 255, 0, 255, 0, 0, 0, 0, 0, 255, 0, 255]);
    }

    #[test]
    fn true_colour_24_bit_cursors_are_bgr_masked_by_the_and_bitmap() {
        // 2×2, bottom-up: bottom row blue, white; top row red, green. Top-right is masked out.
        let mut dib = dib_header(2, 2, 24, 0);
        dib.extend_from_slice(&[255, 0, 0, 255, 255, 255, 0, 0]); // bottom row, padded to 8
        dib.extend_from_slice(&[0, 0, 255, 0, 255, 0, 0, 0]); // top row
        dib.extend_from_slice(&[0, 0, 0, 0]); // mask, bottom row: opaque
        dib.extend_from_slice(&[0b0100_0000, 0, 0, 0]); // top row: right pixel transparent
        let image = decode_dib(&dib, (0, 0)).unwrap();
        assert_eq!(image.rgba, [255, 0, 0, 255, 0, 255, 0, 0, 0, 0, 255, 255, 255, 255, 255, 255]);
    }

    #[test]
    fn animated_cursors_keep_every_frame_in_sequence_order_with_their_rates() {
        // Like the game's Move.ani: frames ping-pong 0..2..1 at 4 jiffies a step.
        let frames = [grey(10), grey(20), grey(30)];
        let file = ani(&frames, 4, 10, Some(&[4, 4, 4, 4]), Some(&[0, 1, 2, 1]));
        let cursor = decode_animated(&file).unwrap();
        assert_eq!(cursor.frames.iter().map(|f| f.rgba[0]).collect::<Vec<_>>(), [10, 20, 30]);
        assert_eq!(cursor.steps, [(0, 4), (1, 4), (2, 4), (1, 4)]);
        assert_eq!(decode(&file).unwrap().rgba[0], 10);
    }

    #[test]
    fn without_rate_and_sequence_chunks_frames_play_in_order_at_the_header_rate() {
        let cursor = decode_animated(&ani(&[grey(1), grey(2)], 2, 5, None, None)).unwrap();
        assert_eq!(cursor.steps, [(0, 5), (1, 5)]);
    }

    #[test]
    fn plain_cur_files_are_one_still_frame() {
        let cursor = decode_animated(&cur()).unwrap();
        assert_eq!(cursor.frames.len(), 1);
        assert_eq!(cursor.frame_at(0.0), 0);
        assert_eq!(cursor.frame_at(100.0), 0);
    }

    #[test]
    fn frame_timing_counts_jiffies_of_one_sixtieth_second_and_loops() {
        // Move.ani: 6 frames, sequence 0 1 2 3 4 5 4 3 2 1, 4 jiffies (1/15 s) per step.
        let steps = [0, 1, 2, 3, 4, 5, 4, 3, 2, 1].map(|f| (f, 4)).to_vec();
        let cursor = AnimatedCursor { frames: Vec::new(), steps };
        let at = |jiffies: f32| cursor.frame_at((jiffies + 0.5) * JIFFY);
        assert_eq!(at(0.0), 0);
        assert_eq!(at(3.0), 0);
        assert_eq!(at(4.0), 1);
        assert_eq!(at(20.0), 5);
        assert_eq!(at(24.0), 4);
        assert_eq!(at(36.0), 1);
        // The loop is 40 jiffies (2/3 s) long.
        assert_eq!(at(40.0), 0);
        assert_eq!(at(44.0), 1);
    }

    #[test]
    fn a_held_step_shows_its_frame_for_its_own_rate() {
        // SetRallyPoint.ani-like tail: frame 0 held for several steps after the run.
        let cursor = AnimatedCursor { frames: Vec::new(), steps: vec![(0, 2), (1, 2), (0, 6)] };
        assert_eq!(cursor.frame_at(3.0 * JIFFY), 1);
        assert_eq!(cursor.frame_at(4.5 * JIFFY), 0);
        assert_eq!(cursor.frame_at(9.5 * JIFFY), 0);
        assert_eq!(cursor.frame_at(10.5 * JIFFY), 0);
        assert_eq!(cursor.frame_at(12.5 * JIFFY), 1);
    }
}

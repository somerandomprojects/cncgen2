//! EA SNR/SNS + EA-XAS v1 decoding, checked sample-for-sample against vgmstream's output for
//! synthetic streams (see tests/fixtures/xas/make_streams.py).

use rts_proto::audio::decode_sps;

/// (channels, sample rate, interleaved samples) from a canonical PCM16 WAV.
fn read_wav(bytes: &[u8]) -> (u16, u32, Vec<i16>) {
    assert_eq!(&bytes[0..4], b"RIFF");
    let (mut at, mut fmt, mut data) = (12, None, None);
    while at + 8 <= bytes.len() {
        let size = u32::from_le_bytes(bytes[at + 4..at + 8].try_into().unwrap()) as usize;
        let body = &bytes[at + 8..at + 8 + size];
        match &bytes[at..at + 4] {
            b"fmt " => fmt = Some((u16::from_le_bytes([body[2], body[3]]), u32::from_le_bytes(body[4..8].try_into().unwrap()))),
            b"data" => data = Some(body.chunks_exact(2).map(|c| i16::from_le_bytes([c[0], c[1]])).collect()),
            _ => {}
        }
        at += 8 + size + size % 2;
    }
    let (channels, rate) = fmt.unwrap();
    (channels, rate, data.unwrap())
}

fn check(name: &str) {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/xas");
    let sps = std::fs::read(dir.join(format!("{name}.sps"))).unwrap();
    let (channels, rate, expected) = read_wav(&std::fs::read(dir.join(format!("{name}.wav"))).unwrap());
    let (clip, used) = decode_sps(&sps).unwrap();
    assert_eq!(used, sps.len(), "stream length");
    assert_eq!((clip.channels, clip.sample_rate), (channels, rate));
    assert_eq!(clip.samples.len(), expected.len());
    let first_diff = clip.samples.iter().zip(&expected).position(|(a, b)| a != b);
    assert_eq!(first_diff, None, "first differing sample");
}

#[test]
fn mono_stream_matches_vgmstream() {
    check("mono");
}

#[test]
fn stereo_stream_matches_vgmstream() {
    check("stereo");
}

#[test]
fn rejects_other_codecs_and_truncation() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/xas");
    let sps = std::fs::read(dir.join("mono.sps")).unwrap();
    let mut other = sps.clone();
    other[4] = (other[4] & 0xF0) | 0x05; // codec 5
    assert!(decode_sps(&other).is_err());
    assert!(decode_sps(&sps[..40]).is_err());
}

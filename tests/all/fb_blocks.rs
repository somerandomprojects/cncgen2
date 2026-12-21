//! Frostbite block decompression.

use crate::common::{stored_block, zlib, zlib_block};
use rts_proto::fb::decompress;

fn text(n: usize) -> Vec<u8> {
    (0..n).map(|i| b"frostbite block "[i % 16] ^ (i / 97) as u8).collect()
}

#[test]
fn stored_block_is_copied() {
    assert_eq!(decompress(&stored_block(b"hello")).unwrap(), b"hello");
}

#[test]
fn zlib_block_is_inflated() {
    let data = text(5000);
    assert_eq!(decompress(&zlib_block(&data)).unwrap(), data);
}

#[test]
fn blocks_are_concatenated() {
    let (a, b) = (text(4000), b"tail".to_vec());
    let stream = [zlib_block(&a), stored_block(&b), zlib_block(&a)].concat();
    assert_eq!(decompress(&stream).unwrap(), [a.clone(), b, a].concat());
}

#[test]
fn type_zero_header_holds_the_zlib_size_in_the_whole_word() {
    let data = text(3000);
    let z = zlib(&data);
    let mut stream = (data.len() as u32).to_be_bytes().to_vec();
    stream.extend((z.len() as u32).to_be_bytes());
    stream.extend(z);
    assert_eq!(decompress(&stream).unwrap(), data);
}

#[test]
fn full_64k_block_stored_raw_reads_as_type_one() {
    // 0x10000 does not fit the 16-bit size field, so it spills into the type half-word.
    let data = text(0x10000);
    let mut stream = 0x10000u32.to_be_bytes().to_vec();
    stream.extend(0x10000u32.to_be_bytes());
    stream.extend(&data);
    assert_eq!(decompress(&stream).unwrap(), data);
}

#[test]
fn empty_input_is_empty_output() {
    assert_eq!(decompress(&[]).unwrap(), Vec::<u8>::new());
}

#[test]
fn malformed_streams_are_errors() {
    let block = zlib_block(&text(2000));
    assert!(decompress(&block[..block.len() - 10]).is_err(), "truncated payload");
    assert!(decompress(&block[..5]).is_err(), "truncated header");
    let mut unknown = stored_block(b"abc");
    unknown[4..6].copy_from_slice(&[0x01, 0x23]);
    assert!(decompress(&unknown).is_err(), "unknown compression type");
    let mut wrong_size = zlib_block(&text(2000));
    wrong_size[0..4].copy_from_slice(&1999u32.to_be_bytes());
    assert!(decompress(&wrong_size).is_err(), "inflated size differs from the header");
}

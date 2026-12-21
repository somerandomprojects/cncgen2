//! Archive indexing and reads over a synthetic data directory:
//! `cas.cat` ("NyanNyanNyanNyan" + 32-byte entries: sha1, offset, size, cas number, little-endian),
//! `cas_NN.cas` payloads, and `Win32/**/*.toc` + `.sb` superbundles (DbObject, optionally
//! XOR-obfuscated: magic 00 D1 CE 00, 257-byte key at 0x128, body at 0x22C, byte ^ key[i % 257] ^ 0x7B).

use std::path::Path;

use crate::common::{Dbo, stored_block, zlib_block};
use rts_proto::fb::{Archive, ArchiveIndex};

const EBX_SHA: [u8; 20] = [1; 20];
const RES_SHA: [u8; 20] = [2; 20];
const CHUNK_SHA: [u8; 20] = [3; 20];
const INLINE_SHA: [u8; 20] = [4; 20];
const CAS_CHUNK: [u8; 16] = [0xC1; 16];
const SB_CHUNK: [u8; 16] = [0xC2; 16];
/// Raw (not block-compressed) bytes; their first 8 bytes are not a valid block header.
const RAW: &[u8] = b"HELLO WORLD RAW! audio stream bytes";
const SB_RAW: &[u8] = b"LOCALIZED raw chunk inside a superbundle";

fn ebx_payload() -> Vec<u8> {
    (0..3000).map(|i| (i * 7 % 251) as u8).collect()
}

fn write_archive(dir: &Path, obfuscate: bool) {
    // CAS file: compressed EBX, compressed res, raw chunk.
    let blobs = [(EBX_SHA, zlib_block(&ebx_payload())), (RES_SHA, stored_block(b"mesh resource")), (CHUNK_SHA, RAW.to_vec())];
    let mut cas = Vec::new();
    let mut cat = b"NyanNyanNyanNyan".to_vec();
    for (sha, blob) in &blobs {
        cat.extend(sha);
        cat.extend((cas.len() as u32).to_le_bytes());
        cat.extend((blob.len() as u32).to_le_bytes());
        cat.extend(1u32.to_le_bytes());
        cas.extend(blob);
    }
    std::fs::write(dir.join("cas_01.cas"), cas).unwrap();
    std::fs::write(dir.join("cas.cat"), cat).unwrap();

    let win = dir.join("Win32");
    std::fs::create_dir_all(win.join("levels")).unwrap();
    let bundle = Dbo::Object(vec![
        ("path", Dbo::String("levels/test")),
        ("ebx", Dbo::List(vec![Dbo::Object(vec![("name", Dbo::String("units/tank")), ("sha1", Dbo::Sha1(EBX_SHA))])])),
        (
            "res",
            Dbo::List(vec![
                Dbo::Object(vec![
                    ("name", Dbo::String("units/tank_mesh")),
                    ("sha1", Dbo::Sha1(RES_SHA)),
                    // Type IDs are stored as signed integers.
                    ("resType", Dbo::I32(0xC000_0001u32 as i32)),
                    ("resMeta", Dbo::Blob((0..16).collect())),
                ]),
                Dbo::Object(vec![
                    ("name", Dbo::String("units/tank_small")),
                    ("sha1", Dbo::Sha1(INLINE_SHA)),
                    ("resType", Dbo::I32(5)),
                    ("idata", Dbo::Blob(zlib_block(b"inline resource data, inline resource data"))),
                ]),
            ]),
        ),
        ("chunks", Dbo::List(vec![Dbo::Object(vec![("id", Dbo::Guid(CAS_CHUNK)), ("sha1", Dbo::Sha1(CHUNK_SHA))])])),
    ])
    .encode();
    let mut sb = vec![0xEE; 10]; // bundles need not start at 0
    let offset = sb.len();
    sb.extend(&bundle);
    std::fs::write(win.join("levels/test.sb"), &sb).unwrap();
    let toc = Dbo::Object(vec![
        (
            "bundles",
            Dbo::List(vec![Dbo::Object(vec![
                ("id", Dbo::String("levels/test")),
                ("offset", Dbo::I64(offset as i64)),
                ("size", Dbo::I64(bundle.len() as i64)),
            ])]),
        ),
        ("cas", Dbo::Bool(true)),
    ])
    .encode();
    std::fs::write(win.join("levels/test.toc"), if obfuscate { obfuscated(&toc) } else { toc }).unwrap();

    // A chunk-only superbundle storing its chunk raw in the .sb.
    let mut loc_sb = vec![0u8; 5];
    loc_sb.extend(SB_RAW);
    std::fs::write(win.join("loc.sb"), loc_sb).unwrap();
    let loc_toc = Dbo::Object(vec![(
        "chunks",
        Dbo::List(vec![Dbo::Object(vec![("id", Dbo::Guid(SB_CHUNK)), ("offset", Dbo::I64(5)), ("size", Dbo::I64(SB_RAW.len() as i64))])]),
    )])
    .encode();
    std::fs::write(win.join("loc.toc"), loc_toc).unwrap();

    // Debug superbundles are skipped; this one is not even parseable.
    std::fs::create_dir_all(win.join("_DEBUG_")).unwrap();
    std::fs::write(win.join("_DEBUG_/broken.toc"), b"not a toc").unwrap();
}

fn obfuscated(body: &[u8]) -> Vec<u8> {
    let key: Vec<u8> = (0..257u32).map(|i| (i * 31 + 17) as u8).collect();
    let mut out = vec![0x00, 0xD1, 0xCE, 0x00];
    out.resize(0x128, 0);
    out.extend(&key);
    out.resize(0x22C, 0);
    out.extend(body.iter().enumerate().map(|(i, b)| b ^ key[i % 257] ^ 0x7B));
    out
}

fn check(archive: &Archive) {
    assert_eq!(archive.read_ebx("units/tank").unwrap(), ebx_payload());
    let (entry, data) = archive.read_res("units/tank_mesh").unwrap();
    assert_eq!(data, b"mesh resource");
    assert_eq!(entry.res_type, 0xC000_0001);
    assert_eq!(entry.meta, std::array::from_fn::<u8, 16, _>(|i| i as u8));
    let (entry, data) = archive.read_res("units/tank_small").unwrap();
    assert_eq!(data, b"inline resource data, inline resource data");
    assert_eq!(entry.res_type, 5);
    assert_eq!(entry.meta, [0; 16]);
    assert_eq!(archive.read_chunk(&CAS_CHUNK).unwrap(), RAW, "raw CAS entries are returned as stored");
    assert_eq!(archive.read_chunk(&SB_CHUNK).unwrap(), SB_RAW);
    assert!(archive.has_chunk(&CAS_CHUNK) && archive.has_chunk(&SB_CHUNK) && !archive.has_chunk(&[9; 16]));
    assert_eq!(archive.ebx.len(), 1);
    assert_eq!(archive.res.len(), 2);
}

#[test]
fn reads_assets_through_toc_bundle_and_catalog() {
    let dir = tempfile::tempdir().unwrap();
    write_archive(dir.path(), false);
    check(&Archive::open(dir.path()).unwrap());
}

#[test]
fn reads_obfuscated_tocs() {
    let dir = tempfile::tempdir().unwrap();
    write_archive(dir.path(), true);
    check(&Archive::open(dir.path()).unwrap());
}

#[test]
fn index_survives_a_serde_round_trip() {
    let dir = tempfile::tempdir().unwrap();
    write_archive(dir.path(), false);
    let index = ArchiveIndex::build(dir.path()).unwrap();
    let bytes = bincode::serde::encode_to_vec(&index, bincode::config::standard()).unwrap();
    let (index, _): (ArchiveIndex, _) = bincode::serde::decode_from_slice(&bytes, bincode::config::standard()).unwrap();
    check(&Archive::with_index(dir.path(), index));
}

#[test]
fn missing_assets_are_errors() {
    let dir = tempfile::tempdir().unwrap();
    write_archive(dir.path(), false);
    let archive = Archive::open(dir.path()).unwrap();
    assert!(archive.read_ebx("units/nope").is_err());
    assert!(archive.read_res("units/nope").is_err());
    assert!(archive.read_chunk(&[9; 16]).is_err());
}

#[test]
fn bad_catalog_magic_is_an_error() {
    let dir = tempfile::tempdir().unwrap();
    write_archive(dir.path(), false);
    std::fs::write(dir.path().join("cas.cat"), b"MeowMeowMeowMeow").unwrap();
    assert!(Archive::open(dir.path()).is_err());
}

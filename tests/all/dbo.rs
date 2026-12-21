//! DbObject (TOC / bundle manifest) deserialization.

use crate::common::Dbo;
use rts_proto::dbo;
use serde::Deserialize;

#[derive(Debug, Deserialize, PartialEq)]
struct Manifest {
    name: String,
    count: i32,
    total: i64,
    scale: f32,
    ratio: f64,
    cas: bool,
    id: [u8; 16],
    sha1: [u8; 20],
    data: Vec<u8>,
    items: Vec<Item>,
    missing: Option<i32>,
}

#[derive(Debug, Deserialize, PartialEq)]
struct Item {
    offset: i64,
    size: i32,
}

fn manifest() -> Dbo {
    Dbo::Object(vec![
        ("name", Dbo::String("win32/levels/mp")),
        ("count", Dbo::I32(-12)),
        ("total", Dbo::I64(1 << 40)),
        ("scale", Dbo::F32(0.25)),
        ("ratio", Dbo::F64(-1.5)),
        ("cas", Dbo::Bool(true)),
        ("id", Dbo::Guid(*b"0123456789abcdef")),
        ("sha1", Dbo::Sha1([7; 20])),
        ("data", Dbo::Blob(vec![1, 2, 3])),
        (
            "items",
            Dbo::List(vec![
                Dbo::Object(vec![("offset", Dbo::I64(16)), ("size", Dbo::I32(32))]),
                Dbo::Object(vec![("offset", Dbo::I64(48)), ("size", Dbo::I32(8))]),
            ]),
        ),
    ])
}

#[test]
fn reads_every_value_type_into_a_struct() {
    let m: Manifest = dbo::from_slice(&manifest().encode()).unwrap();
    assert_eq!(
        m,
        Manifest {
            name: "win32/levels/mp".into(),
            count: -12,
            total: 1 << 40,
            scale: 0.25,
            ratio: -1.5,
            cas: true,
            id: *b"0123456789abcdef",
            sha1: [7; 20],
            data: vec![1, 2, 3],
            items: vec![Item { offset: 16, size: 32 }, Item { offset: 48, size: 8 }],
            missing: None,
        }
    );
}

#[derive(Debug, Deserialize, PartialEq)]
struct Pick {
    after: i32,
}

#[test]
fn skips_unknown_fields_including_nested_containers() {
    let doc = Dbo::Object(vec![
        ("skipped", Dbo::List(vec![Dbo::Object(vec![("deep", Dbo::Blob(vec![0; 300]))]), Dbo::String("x")])),
        ("also", Dbo::Object(vec![("n", Dbo::I64(1))])),
        ("after", Dbo::I32(99)),
    ]);
    assert_eq!(dbo::from_slice::<Pick>(&doc.encode()).unwrap(), Pick { after: 99 });
}

#[test]
fn long_containers_use_multi_byte_sizes() {
    // 200 items push the list size past 127, so its LEB128 size takes two bytes.
    let items = (0..200).map(Dbo::I32).collect();
    let v: Vec<i32> = dbo::from_slice(&Dbo::List(items).encode()).unwrap();
    assert_eq!(v, (0..200).collect::<Vec<_>>());
}

#[test]
fn truncated_input_is_an_error() {
    let bytes = manifest().encode();
    assert!(dbo::from_slice::<Manifest>(&bytes[..bytes.len() / 2]).is_err());
    assert!(dbo::from_slice::<Manifest>(&[]).is_err());
}

#[test]
fn unknown_type_is_an_error() {
    // Type 0x1F is not a DbObject type.
    assert!(dbo::from_slice::<i32>(&[0x9F, 0, 0, 0, 0]).is_err());
}

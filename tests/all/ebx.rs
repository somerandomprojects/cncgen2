//! EBX parsing and serde over a hand-built partition.
//!
//! Layout (as stored by this game): a 0x50-byte header of u32s
//! [magic, strings offset, _, import count, _, instance-repeater count, complex count, field count,
//! names length, strings length, array count, payload length] with the file GUID at 0x30; then
//! imports (file GUID, instance GUID), NUL-separated names, 16-byte field descriptors
//! (name hash, type, reference, offset, _), 16-byte complex descriptors (name hash, first field,
//! field count, _, _, size, _), 12-byte instance repeaters (_, count, complex), 16-byte alignment,
//! 12-byte array repeaters (offset, count, complex). The string table, instance payload
//! (GUID + data per instance) and array data follow at the strings offset.
//! Names are identified by `h = 5381; h = h * 33 ^ byte`. A field's kind is `(type >> 4) & 0x1F`.

use rts_proto::ebx::{self, Ebx, Ref, Value};
use serde::Deserialize;

const FILE_GUID: [u8; 16] = [0xF1; 16];
const IMPORT: ([u8; 16], [u8; 16]) = ([0xA1; 16], [0xA2; 16]);
const GUID_A: [u8; 16] = [0x0A; 16];
const GUID_B: [u8; 16] = [0x0B; 16];
const ASSET: [u8; 16] = *b"asset-guid-bytes";

fn hash(name: &str) -> u32 {
    name.bytes().fold(5381u32, |h, c| h.wrapping_mul(33) ^ c as u32)
}

// Field kinds.
const BASE: u16 = 0x0;
const ARRAY: u16 = 0x4;
const REF: u16 = 0x3;
const STRING: u16 = 0x7;
const ENUM: u16 = 0x8;
const BOOL: u16 = 0xA;
const INT32: u16 = 0xF;
const FLOAT32: u16 = 0x13;
const GUID: u16 = 0x15;

struct Field(&'static str, u16, u16, u32);
struct Complex(&'static str, u32, u8, u16);

fn weapon(out: &mut Vec<u8>, id: i32, name: u32, damage: f32, count: i32, enabled: bool, kind: u32, tags: u32, target: u32, source: u32, label: u32) {
    out.extend(id.to_le_bytes());
    out.extend(name.to_le_bytes());
    out.extend(damage.to_le_bytes());
    out.extend(count.to_le_bytes());
    out.extend([enabled as u8, 0, 0, 0]);
    out.extend(kind.to_le_bytes());
    out.extend(tags.to_le_bytes());
    out.extend(target.to_le_bytes());
    out.extend(source.to_le_bytes());
    out.extend(ASSET);
    out.extend(label.to_le_bytes());
}

fn partition() -> Vec<u8> {
    let fields = [
        // Complex 0 "Weapon" (fields 0..11).
        Field("$", BASE, 3, 0x00),
        Field("Name", STRING, 0, 0x04),
        Field("Damage", FLOAT32, 0, 0x08),
        Field("Count", INT32, 0, 0x0C),
        Field("Enabled", BOOL, 0, 0x10),
        Field("Kind", ENUM, 2, 0x14),
        Field("Tags", ARRAY, 1, 0x18),
        Field("Target", REF, 0, 0x1C),
        Field("Source", REF, 0, 0x20),
        Field("Asset", GUID, 0, 0x24),
        Field("Label", STRING, 0, 0x34),
        // Complex 1 "int32-Array": its member.
        Field("member", INT32, 0, 0),
        // Complex 2 "WeaponKind": enum members, value in the offset.
        Field("Kind_Cannon", 0, 0, 0),
        Field("Kind_Laser", 0, 0, 1),
        // Complex 3 "DataBase".
        Field("Id", INT32, 0, 0),
    ];
    let complexes =
        [Complex("Weapon", 0, 11, 0x38), Complex("int32-Array", 11, 1, 4), Complex("WeaponKind", 12, 2, 4), Complex("DataBase", 14, 1, 4)];
    let strings = b"alpha\0beta\0".to_vec();

    let mut names = Vec::new();
    for n in fields.iter().map(|f| f.0).chain(complexes.iter().map(|c| c.0)) {
        names.extend(n.as_bytes());
        names.push(0);
    }

    let mut meta = Vec::new();
    meta.extend(IMPORT.0);
    meta.extend(IMPORT.1);
    meta.extend(&names);
    for f in &fields {
        meta.extend(hash(f.0).to_le_bytes());
        meta.extend((f.1 << 4).to_le_bytes());
        meta.extend(f.2.to_le_bytes());
        meta.extend(f.3.to_le_bytes());
        meta.extend(0u32.to_le_bytes());
    }
    for c in &complexes {
        meta.extend(hash(c.0).to_le_bytes());
        meta.extend(c.1.to_le_bytes());
        meta.extend([c.2, 4, 0, 0]);
        meta.extend(c.3.to_le_bytes());
        meta.extend([0, 0]);
    }
    meta.extend([0u32, 2, 0].iter().flat_map(|v| v.to_le_bytes())); // 2 instances of complex 0
    while (0x50 + meta.len()) % 16 != 0 {
        meta.push(0);
    }
    // Arrays: A's tags (3 items at offset 0), B's tags (empty).
    meta.extend([0u32, 3, 1, 12, 0, 1].iter().flat_map(|v| v.to_le_bytes()));
    let strings_at = 0x50 + meta.len();

    let mut payload = Vec::new();
    payload.extend(GUID_A);
    weapon(&mut payload, 42, 0, 12.5, -7, true, 1, 0, 0, 0x8000_0000, u32::MAX);
    payload.extend(GUID_B);
    weapon(&mut payload, 43, 6, 0.0, 3, false, 0, 1, 1, 0, 0);
    let array_data: Vec<u8> = [3i32, 5, 8].iter().flat_map(|v| v.to_le_bytes()).collect();

    let header = [
        ebx::MAGIC,
        strings_at as u32,
        0,
        1,
        0,
        1,
        complexes.len() as u32,
        fields.len() as u32,
        names.len() as u32,
        strings.len() as u32,
        2,
        payload.len() as u32,
    ];
    let mut d: Vec<u8> = header.iter().flat_map(|v| v.to_le_bytes()).collect();
    d.extend(FILE_GUID);
    d.resize(0x50, 0);
    d.extend(meta);
    d.extend(strings);
    d.extend(payload);
    d.extend(array_data);
    d
}

#[test]
fn parses_instances_into_a_value_tree() {
    let d = partition();
    assert_eq!(ebx::file_guid(&d).unwrap(), FILE_GUID);
    let ebx = Ebx::parse(&d).unwrap();
    assert_eq!(ebx.imports, vec![IMPORT]);
    assert_eq!(ebx.instances.len(), 2);
    let a = &ebx.instances[0];
    assert_eq!((a.guid, a.type_name.as_str()), (GUID_A, "Weapon"));
    assert_eq!(a.value.type_name(), Some("Weapon"));
    let v = &a.value;
    assert_eq!(v.field("Id").and_then(Value::as_i64), Some(42), "inherited field via the base struct");
    assert_eq!(v.field("Name").and_then(Value::as_str), Some("alpha"));
    assert_eq!(v.field("Damage").and_then(Value::as_f32), Some(12.5));
    assert_eq!(v.field("Count").and_then(Value::as_i64), Some(-7));
    assert_eq!(v.field("Enabled").and_then(Value::as_bool), Some(true));
    assert_eq!(v.field("Kind").and_then(Value::as_i64), Some(1));
    assert_eq!(v.field("Kind").and_then(Value::enum_name), Some("Kind_Laser"));
    assert_eq!(v.field("Tags").unwrap().items().iter().map(|t| t.as_i64().unwrap()).collect::<Vec<_>>(), [3, 5, 8]);
    assert_eq!(v.field("Asset").and_then(Value::as_guid), Some(&ASSET));
    assert!(matches!(v.field("Label"), Some(Value::String(None))));
    assert!(matches!(v.field("Target"), Some(Value::Null)));
    assert!(matches!(v.field("Source"), Some(Value::Import(0))));

    let b = &ebx.instances[1];
    assert_eq!(b.value.field("Name").and_then(Value::as_str), Some("beta"));
    assert!(b.value.field("Tags").unwrap().items().is_empty());
    let target = ebx.instance(b.value.field("Target").unwrap()).expect("in-file reference");
    assert_eq!(target.guid, GUID_A);
    assert_eq!(ebx.instances_of("Weapon").count(), 2);
    assert_eq!(ebx.instances_of("Other").count(), 0);
}

#[derive(Debug, Deserialize, PartialEq)]
#[allow(non_camel_case_types)]
enum WeaponKind {
    Kind_Cannon,
    Kind_Laser,
}

#[derive(Debug, Deserialize, PartialEq)]
#[serde(rename_all = "PascalCase")]
struct Weapon {
    #[serde(rename = "$type")]
    ty: String,
    id: u32,
    name: String,
    damage: f32,
    count: i32,
    enabled: bool,
    kind: WeaponKind,
    tags: Vec<i64>,
    target: Ref,
    source: Option<Ref>,
    asset: [u8; 16],
    label: Option<String>,
}

#[derive(Debug, Deserialize, PartialEq)]
#[serde(rename_all = "PascalCase")]
struct KindAs {
    #[serde(rename = "Kind")]
    number: i64,
}

#[derive(Debug, Deserialize, PartialEq)]
#[serde(rename_all = "PascalCase")]
struct KindName {
    kind: String,
    damage: i64,
}

#[test]
fn deserializes_instances_into_structs() {
    let ebx = Ebx::parse(&partition()).unwrap();
    let all: Vec<Weapon> = ebx.read_all("Weapon").collect::<Result<_, _>>().unwrap();
    assert_eq!(
        all[0],
        Weapon {
            ty: "Weapon".into(),
            id: 42,
            name: "alpha".into(),
            damage: 12.5,
            count: -7,
            enabled: true,
            kind: WeaponKind::Kind_Laser,
            tags: vec![3, 5, 8],
            target: Ref::Null,
            source: Some(Ref::Import { file: IMPORT.0, instance: IMPORT.1 }),
            asset: ASSET,
            label: None,
        }
    );
    assert_eq!(all[1].kind, WeaponKind::Kind_Cannon);
    assert_eq!(all[1].target, Ref::Instance(0));
    assert_eq!(all[1].source, None);
    assert_eq!(ebx.read_ref::<Weapon>(&all[1].target).unwrap().unwrap().name, "alpha");

    // Enums also read as their number or member name, floats as integers.
    let a = &ebx.instances[0];
    assert_eq!(ebx::from_instance::<KindAs>(&ebx, a).unwrap(), KindAs { number: 1 });
    assert_eq!(ebx::from_instance::<KindName>(&ebx, a).unwrap(), KindName { kind: "Kind_Laser".into(), damage: 12 });
}

#[test]
fn rejects_bad_input() {
    let mut d = partition();
    d[0] ^= 1;
    assert!(Ebx::parse(&d).is_err());
    assert!(ebx::file_guid(&d).is_err());
    assert!(Ebx::parse(&partition()[..0x40]).is_err());
}

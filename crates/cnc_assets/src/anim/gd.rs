//! EA ANT "GD" packages: a reflection table (`GD.REFL`) describing every type, then one
//! `GD.DATA` chunk per object. Objects are read through the reflection table into a [`Value`]
//! tree and deserialized with serde, so asset types are plain `#[derive(Deserialize)]` structs.

use std::collections::HashMap;
use std::fmt;
use std::io::Cursor;

use anyhow::{Context, Result, ensure};
use binrw::{BinRead, binread};
use serde::de::{self, DeserializeOwned, IntoDeserializer, MapAccess, SeqAccess, Visitor};

#[binread]
#[br(little)]
struct ChunkHeader {
    /// `GD.` + four-letter tag + `l` (little-endian).
    tag: [u8; 8],
    /// Whole chunk, header included.
    size: u32,
    _payload: u32,
}

#[binread]
#[br(little)]
struct TypeRecord {
    _flags: i32,
    _kind: i32,
    size: u32,
    align: u32,
    /// Offset of the string table from the record; field records fill the gap after the header.
    strings: u32,
    _strings_len: u32,
    _reserved: u32,
    id: u32,
}

#[binread]
#[br(little)]
struct FieldRecord {
    type_id: u32,
    size: u32,
    offset: u32,
    /// Offset of the field name within the type's string table.
    name: u32,
    /// 1 for a scalar, N for a fixed array, [`DYNAMIC`] for a growable array.
    count: u32,
    _flags: u32,
    _default: u64,
}

/// Header of an object inside a `GD.DATA` chunk.
#[binread]
#[br(little)]
struct ObjectHeader {
    #[br(pad_before = 0x10)]
    type_id: u32,
    /// Offset of the instance data from the header.
    #[br(pad_before = 0x08)]
    instance: u32,
}

/// Dynamic arrays and strings: element count, capacity, data offset from the chunk base.
#[binread]
#[br(little)]
struct ArrayHeader {
    len: u32,
    _capacity: u32,
    data: u64,
}

const DYNAMIC: u32 = 65537;
const RECORD: usize = 0x20;

struct Field {
    name: String,
    type_id: u32,
    offset: u32,
    count: u32,
}

struct Type {
    name: String,
    size: u32,
    align: u32,
    fields: Vec<Field>,
}

impl Type {
    /// Array stride.
    fn stride(&self) -> usize {
        let align = self.align.max(1) as usize;
        (self.size as usize).div_ceil(align) * align
    }
}

/// A reflected value. Structs keep their base-class chain under [`BASE_FIELD`].
#[derive(Debug, Clone)]
pub enum Value {
    Struct {
        ty: String,
        fields: Vec<(String, Value)>,
    },
    Array(Vec<Value>),
    /// Byte arrays (`UInt8`/`Int8` arrays) kept compact.
    Bytes(Vec<u8>),
    Bool(bool),
    Int(i64),
    Float(f32),
    String(String),
    /// Local asset reference: a GUID whose only non-zero part is `Data1`.
    Id(u32),
    Guid([u8; 16]),
    Null,
}

/// Field holding the base-class part of an object.
pub const BASE_FIELD: &str = "__base";

pub struct Package {
    data: Vec<u8>,
    types: HashMap<u32, Type>,
    /// Chunk base of every object (its header sits at the base), in file order.
    objects: Vec<usize>,
}

fn cstr(d: &[u8], at: usize) -> Result<String> {
    let s = d.get(at..).context("string out of range")?;
    let n = s.iter().position(|&b| b == 0).context("unterminated string")?;
    Ok(String::from_utf8_lossy(&s[..n]).into_owned())
}

fn read<T: for<'a> BinRead<Args<'a> = ()> + binrw::meta::ReadEndian>(d: &[u8], at: usize) -> Result<T> {
    let mut c = Cursor::new(d);
    c.set_position(at as u64);
    Ok(T::read(&mut c)?)
}

fn u64_at(d: &[u8], at: usize) -> Result<usize> {
    Ok(u64::from_le_bytes(d.get(at..at + 8).context("offset out of range")?.try_into()?) as usize)
}

impl Package {
    pub fn parse(data: Vec<u8>) -> Result<Package> {
        let refl = data.windows(8).position(|w| w == b"GD.REFLl").context("no GD.REFL chunk")?;
        let base = refl + 0x10;
        let count = u64_at(&data, base)?;
        let mut types = HashMap::new();
        // Slot 0 of the offset table holds the count itself.
        for i in 1..count {
            let rec = base + u64_at(&data, base + i * 8)?;
            let t: TypeRecord = read(&data, rec)?;
            let strings = rec + t.strings as usize;
            let name = cstr(&data, strings + 1)?;
            let mut fields = Vec::new();
            for f in 0..(t.strings as usize).saturating_sub(RECORD) / RECORD {
                let r: FieldRecord = read(&data, rec + RECORD * (f + 1))?;
                if r.size == 0 && r.count == 0 {
                    continue;
                }
                fields.push(Field { name: cstr(&data, strings + r.name as usize)?, type_id: r.type_id, offset: r.offset, count: r.count });
            }
            types.insert(t.id, Type { name, size: t.size, align: t.align, fields });
        }
        let mut objects = Vec::new();
        let mut at = refl + read::<ChunkHeader>(&data, refl)?.size as usize;
        while at + 16 <= data.len() {
            let h: ChunkHeader = read(&data, at)?;
            ensure!(&h.tag[..3] == b"GD." && h.size >= 16, "bad GD chunk at {at:#x}");
            if &h.tag == b"GD.DATAl" {
                objects.push(at + 0x10);
            }
            at += h.size as usize;
        }
        Ok(Package { data, types, objects })
    }

    pub fn object_count(&self) -> usize {
        self.objects.len()
    }

    /// Type name of object `i`, without reading it.
    pub fn type_name(&self, i: usize) -> Option<&str> {
        let h: ObjectHeader = read(&self.data, self.objects[i]).ok()?;
        self.types.get(&h.type_id).map(|t| t.name.as_str())
    }

    pub fn object(&self, i: usize) -> Result<Value> {
        let base = self.objects[i];
        self.read_object(base, base)
    }

    fn read_object(&self, base: usize, header: usize) -> Result<Value> {
        let h: ObjectHeader = read(&self.data, header)?;
        self.read_type(base, h.type_id, header + h.instance as usize)
    }

    fn ty(&self, id: u32) -> Result<&Type> {
        self.types.get(&id).with_context(|| format!("unknown GD type {id}"))
    }

    fn read_type(&self, base: usize, type_id: u32, at: usize) -> Result<Value> {
        let t = self.ty(type_id)?;
        let d = &self.data;
        let bytes = |n: usize| d.get(at..at + n).context("value out of range");
        match t.name.as_str() {
            "Guid" => {
                let g: [u8; 16] = bytes(16)?.try_into()?;
                return Ok(if g[4..].iter().all(|&b| b == 0) { Value::Id(u32::from_le_bytes(g[..4].try_into()?)) } else { Value::Guid(g) });
            }
            "String" => {
                let a: ArrayHeader = read(d, at)?;
                let start = base + a.data as usize;
                // The length counts the terminating NUL.
                let s = d.get(start..start + (a.len as usize).saturating_sub(1)).context("string out of range")?;
                return Ok(Value::String(String::from_utf8_lossy(s).into_owned()));
            }
            "DataRef" => {
                let ptr = u64_at(d, at)?;
                return if ptr == 0 { Ok(Value::Null) } else { self.read_object(base, base + ptr) };
            }
            _ => {}
        }
        Ok(match type_id {
            1 => Value::Bool(bytes(1)?[0] != 0),
            2 => Value::Int(bytes(1)?[0] as i8 as i64),
            3 => Value::Int(bytes(1)?[0] as i64),
            4 => Value::Int(i16::from_le_bytes(bytes(2)?.try_into()?) as i64),
            5 => Value::Int(u16::from_le_bytes(bytes(2)?.try_into()?) as i64),
            6 => Value::Int(i32::from_le_bytes(bytes(4)?.try_into()?) as i64),
            7 => Value::Int(u32::from_le_bytes(bytes(4)?.try_into()?) as i64),
            10 => Value::Float(f32::from_le_bytes(bytes(4)?.try_into()?)),
            _ => {
                let mut fields = Vec::with_capacity(t.fields.len());
                for f in &t.fields {
                    fields.push((f.name.clone(), self.read_field(base, f, at + f.offset as usize)?));
                }
                Value::Struct { ty: t.name.clone(), fields }
            }
        })
    }

    fn read_field(&self, base: usize, f: &Field, at: usize) -> Result<Value> {
        let (start, len) = match f.count {
            DYNAMIC => {
                let a: ArrayHeader = read(&self.data, at)?;
                (base + a.data as usize, a.len as usize)
            }
            1 => return self.read_type(base, f.type_id, at),
            n => (at, n as usize),
        };
        if matches!(f.type_id, 2 | 3) {
            let b = self.data.get(start..start + len).context("array out of range")?;
            return Ok(Value::Bytes(b.to_vec()));
        }
        let stride = self.ty(f.type_id)?.stride();
        let items = (0..len).map(|i| self.read_type(base, f.type_id, start + i * stride)).collect::<Result<_>>()?;
        Ok(Value::Array(items))
    }
}

impl Value {
    pub fn type_name(&self) -> Option<&str> {
        match self {
            Value::Struct { ty, .. } => Some(ty),
            _ => None,
        }
    }

    /// Field lookup through the base-class chain.
    pub fn field(&self, name: &str) -> Option<&Value> {
        let Value::Struct { fields, .. } = self else { return None };
        fields
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v)
            .or_else(|| fields.iter().find(|(k, _)| k == BASE_FIELD).and_then(|(_, b)| b.field(name)))
    }
}

#[derive(Debug)]
pub struct Error(String);

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Error {}

impl de::Error for Error {
    fn custom<T: fmt::Display>(msg: T) -> Self {
        Error(msg.to_string())
    }
}

pub fn from_value<T: DeserializeOwned>(value: &Value) -> Result<T> {
    T::deserialize(value).map_err(|e| anyhow::anyhow!("{e}"))
}

/// Base-class fields first, then the most-derived ones (which win on duplicate names).
/// The class name is exposed as a `$type` field.
fn flatten(value: &Value, out: &mut Vec<(String, Value)>) {
    if let Value::Struct { fields, .. } = value {
        for (k, v) in fields {
            if k == BASE_FIELD {
                flatten(v, out);
            }
        }
        for (k, v) in fields.iter().filter(|(k, _)| k != BASE_FIELD) {
            out.retain(|(o, _)| o != k);
            out.push((k.clone(), v.clone()));
        }
    }
}

impl<'de> de::Deserializer<'de> for &Value {
    type Error = Error;

    fn deserialize_any<V: Visitor<'de>>(self, visitor: V) -> std::result::Result<V::Value, Error> {
        match self {
            Value::Struct { ty, .. } => {
                let mut fields = vec![("$type".to_owned(), Value::String(ty.clone()))];
                flatten(self, &mut fields);
                visitor.visit_map(Fields { fields: fields.into_iter(), value: None })
            }
            Value::Array(items) => visitor.visit_seq(Items(items.iter())),
            Value::Bytes(b) => visitor.visit_seq(Bytes(b.iter())),
            Value::Bool(b) => visitor.visit_bool(*b),
            Value::Int(i) => visitor.visit_i64(*i),
            Value::Float(f) => visitor.visit_f32(*f),
            Value::String(s) => visitor.visit_str(s),
            Value::Id(id) => visitor.visit_u32(*id),
            Value::Guid(g) => visitor.visit_bytes(g),
            Value::Null => visitor.visit_none(),
        }
    }

    fn deserialize_option<V: Visitor<'de>>(self, visitor: V) -> std::result::Result<V::Value, Error> {
        match self {
            Value::Null => visitor.visit_none(),
            v => visitor.visit_some(v),
        }
    }

    serde::forward_to_deserialize_any! {
        bool i8 i16 i32 i64 i128 u8 u16 u32 u64 u128 f32 f64 char str string bytes byte_buf unit
        unit_struct newtype_struct seq tuple tuple_struct map struct enum identifier ignored_any
    }
}

struct Items<'a>(std::slice::Iter<'a, Value>);

impl<'de> SeqAccess<'de> for Items<'_> {
    type Error = Error;

    fn next_element_seed<T: de::DeserializeSeed<'de>>(&mut self, seed: T) -> std::result::Result<Option<T::Value>, Error> {
        self.0.next().map(|v| seed.deserialize(v)).transpose()
    }
}

struct Bytes<'a>(std::slice::Iter<'a, u8>);

impl<'de> SeqAccess<'de> for Bytes<'_> {
    type Error = Error;

    fn next_element_seed<T: de::DeserializeSeed<'de>>(&mut self, seed: T) -> std::result::Result<Option<T::Value>, Error> {
        self.0.next().map(|&b| seed.deserialize(IntoDeserializer::<Error>::into_deserializer(b))).transpose()
    }

    fn size_hint(&self) -> Option<usize> {
        Some(self.0.len())
    }
}

struct Fields {
    fields: std::vec::IntoIter<(String, Value)>,
    value: Option<Value>,
}

impl<'de> MapAccess<'de> for Fields {
    type Error = Error;

    fn next_key_seed<K: de::DeserializeSeed<'de>>(&mut self, seed: K) -> std::result::Result<Option<K::Value>, Error> {
        match self.fields.next() {
            Some((k, v)) => {
                self.value = Some(v);
                seed.deserialize(IntoDeserializer::<Error>::into_deserializer(k)).map(Some)
            }
            None => Ok(None),
        }
    }

    fn next_value_seed<V: de::DeserializeSeed<'de>>(&mut self, seed: V) -> std::result::Result<V::Value, Error> {
        let v = self.value.take().ok_or_else(|| Error("value without key".into()))?;
        seed.deserialize(&v)
    }
}

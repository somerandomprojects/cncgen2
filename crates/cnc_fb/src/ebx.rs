//! Frostbite 2 EBX (partitioned asset) reader, producing a dynamic value tree.

use std::collections::HashMap;

use anyhow::{Result, bail, ensure};

use crate::fb::Guid;

mod de;
pub use de::{Error as DeError, Ref, from_instance, from_value};

#[derive(Debug, Clone)]
pub enum Value {
    Struct(Vec<(String, Value)>),
    Array(Vec<Value>),
    Import(usize),
    Instance(usize),
    Null,
    String(Option<String>),
    /// Integers of any width.
    Int(i64),
    /// Enum value with its declared member name (e.g. `UnitCategory_Infantry`), if the file declares it.
    Enum(i64, Option<String>),
    Float(f64),
    Bool(bool),
    Guid(Guid),
    /// SHA1 and other raw byte fields.
    Bytes(Vec<u8>),
}

impl Value {
    /// Field lookup that walks into the inherited `$` base structs.
    pub fn field(&self, name: &str) -> Option<&Value> {
        let Value::Struct(fields) = self else { return None };
        fields
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v)
            .or_else(|| fields.iter().find(|(k, _)| k == BASE_FIELD).and_then(|(_, base)| base.field(name)))
    }

    pub fn items(&self) -> &[Value] {
        match self {
            Value::Array(v) => v,
            _ => &[],
        }
    }

    pub fn as_i64(&self) -> Option<i64> {
        match self {
            Value::Int(v) | Value::Enum(v, _) => Some(*v),
            _ => None,
        }
    }

    pub fn as_f32(&self) -> Option<f32> {
        match self {
            Value::Float(v) => Some(*v as f32),
            Value::Int(v) | Value::Enum(v, _) => Some(*v as f32),
            _ => None,
        }
    }

    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Value::Bool(v) => Some(*v),
            _ => None,
        }
    }

    /// Class name of a struct value.
    pub fn type_name(&self) -> Option<&str> {
        match self {
            Value::Struct(fields) => fields.iter().find(|(k, _)| k == TYPE_FIELD).and_then(|(_, v)| v.as_str()),
            _ => None,
        }
    }

    /// Declared member name of an enum value.
    pub fn enum_name(&self) -> Option<&str> {
        match self {
            Value::Enum(_, Some(name)) => Some(name),
            _ => None,
        }
    }

    pub fn as_guid(&self) -> Option<&Guid> {
        match self {
            Value::Guid(g) => Some(g),
            _ => None,
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            Value::String(Some(s)) => Some(s),
            _ => None,
        }
    }
}

pub struct Instance {
    pub guid: Guid,
    /// Class name, e.g. `RtsWeaponData`.
    pub type_name: String,
    pub value: Value,
}

pub struct Ebx {
    /// (file GUID, instance GUID) of each referenced external instance.
    pub imports: Vec<(Guid, Guid)>,
    pub instances: Vec<Instance>,
}

#[derive(Clone, Copy)]
struct Field {
    hash: u32,
    ty: u16,
    reference: u16,
    offset: u32,
}

#[derive(Clone, Copy)]
struct Complex {
    hash: u32,
    field_start: u32,
    field_count: u8,
    size: u16,
}

struct Reader<'a> {
    d: &'a [u8],
    names: HashMap<u32, String>,
    fields: Vec<Field>,
    complexes: Vec<Complex>,
    arrays: Vec<(u32, u32, u32)>,
    strings_at: usize,
    arrays_at: usize,
}

fn name_hash(name: &[u8]) -> u32 {
    name.iter().fold(5381u32, |h, &c| h.wrapping_mul(33) ^ c as u32)
}

fn u32_at(d: &[u8], o: usize) -> Result<u32> {
    ensure!(o + 4 <= d.len(), "EBX read out of range at {o:#x}");
    Ok(u32::from_le_bytes(d[o..o + 4].try_into()?))
}

fn guid_at(d: &[u8], o: usize) -> Result<Guid> {
    ensure!(o + 16 <= d.len(), "EBX read out of range at {o:#x}");
    Ok(d[o..o + 16].try_into()?)
}

pub const MAGIC: u32 = 0x0FB2_D1CE;

/// Pseudo-field holding each struct's class name.
pub const TYPE_FIELD: &str = "$type";
/// Field holding the inherited base class.
pub const BASE_FIELD: &str = "$";

/// Only the file GUID, without parsing the rest.
pub fn file_guid(d: &[u8]) -> Result<Guid> {
    ensure!(u32_at(d, 0)? == MAGIC, "bad EBX magic");
    guid_at(d, 0x30)
}

impl Ebx {
    pub fn parse(d: &[u8]) -> Result<Ebx> {
        let h = |i: usize| u32_at(d, i * 4);
        ensure!(h(0)? == MAGIC, "bad EBX magic");
        let strings_at = h(1)? as usize;
        let import_count = h(3)? as usize;
        let repeater_count = h(5)? as usize;
        let complex_count = h(6)? as usize;
        let field_count = h(7)? as usize;
        let names_len = h(8)? as usize;
        let strings_len = h(9)? as usize;
        let array_count = h(10)? as usize;
        let payload_len = h(11)? as usize;

        let mut o = 0x50;
        let imports = (0..import_count).map(|i| Ok((guid_at(d, o + i * 32)?, guid_at(d, o + i * 32 + 16)?))).collect::<Result<Vec<_>>>()?;
        o += import_count * 32;
        let names = d[o..o + names_len]
            .split(|&b| b == 0)
            .filter(|n| !n.is_empty())
            .map(|n| (name_hash(n), String::from_utf8_lossy(n).into_owned()))
            .collect();
        o += names_len;
        let fields = (0..field_count)
            .map(|i| {
                let a = o + i * 16;
                Ok(Field {
                    hash: u32_at(d, a)?,
                    ty: u16::from_le_bytes([d[a + 4], d[a + 5]]),
                    reference: u16::from_le_bytes([d[a + 6], d[a + 7]]),
                    offset: u32_at(d, a + 8)?,
                })
            })
            .collect::<Result<Vec<_>>>()?;
        o += field_count * 16;
        let complexes = (0..complex_count)
            .map(|i| {
                let a = o + i * 16;
                Ok(Complex {
                    hash: u32_at(d, a)?,
                    field_start: u32_at(d, a + 4)?,
                    field_count: d[a + 8],
                    size: u16::from_le_bytes([d[a + 12], d[a + 13]]),
                })
            })
            .collect::<Result<Vec<_>>>()?;
        o += complex_count * 16;
        let repeaters = (0..repeater_count).map(|i| Ok((u32_at(d, o + i * 12 + 4)?, u32_at(d, o + i * 12 + 8)?))).collect::<Result<Vec<_>>>()?;
        o = (o + repeater_count * 12 + 15) & !15;
        let arrays = (0..array_count)
            .map(|i| Ok((u32_at(d, o + i * 12)?, u32_at(d, o + i * 12 + 4)?, u32_at(d, o + i * 12 + 8)?)))
            .collect::<Result<Vec<_>>>()?;

        let payload_at = strings_at + strings_len;
        let r = Reader { d, names, fields, complexes, arrays, strings_at, arrays_at: payload_at + payload_len };

        let mut instances = Vec::new();
        let mut p = payload_at;
        for (count, complex) in repeaters {
            let c = r.complex(complex as usize)?;
            let (size, type_name) = (c.size as usize, r.name(c.hash));
            for _ in 0..count {
                let guid = guid_at(d, p)?;
                let value = r.read_complex(complex as usize, p + 16)?;
                instances.push(Instance { guid, type_name: type_name.clone(), value });
                p += 16 + size;
            }
        }
        Ok(Ebx { imports, instances })
    }

    /// Instances of one class.
    pub fn instances_of<'a>(&'a self, type_name: &'a str) -> impl Iterator<Item = &'a Instance> + 'a {
        self.instances.iter().filter(move |i| i.type_name == type_name)
    }

    /// Instance references are 1-based; 0 is null.
    pub fn instance(&self, v: &Value) -> Option<&Instance> {
        match v {
            Value::Instance(i) => self.instances.get(i.checked_sub(1)?),
            _ => None,
        }
    }
}

impl Reader<'_> {
    fn complex(&self, i: usize) -> Result<Complex> {
        match self.complexes.get(i) {
            Some(c) => Ok(*c),
            None => bail!("complex index {i} out of range"),
        }
    }

    fn name(&self, hash: u32) -> String {
        self.names.get(&hash).cloned().unwrap_or_else(|| format!("{hash:#x}"))
    }

    /// Enum types are complexes whose fields are the members, with the value stored as the offset.
    fn enum_member(&self, complex: usize, value: i64) -> Option<String> {
        let c = self.complexes.get(complex)?;
        let start = c.field_start as usize;
        self.fields.get(start..start + c.field_count as usize)?.iter().find(|f| f.offset as i64 == value).map(|f| self.name(f.hash))
    }

    fn read_complex(&self, index: usize, at: usize) -> Result<Value> {
        let c = self.complex(index)?;
        let mut fields = Vec::with_capacity(c.field_count as usize + 1);
        // Class name as a pseudo-field, so typed readers can see it (`#[serde(rename = "$type")]`).
        fields.push((TYPE_FIELD.to_owned(), Value::String(Some(self.name(c.hash)))));
        for f in &self.fields[c.field_start as usize..c.field_start as usize + c.field_count as usize] {
            fields.push((self.name(f.hash), self.read_field(*f, at + f.offset as usize)?));
        }
        Ok(Value::Struct(fields))
    }

    fn kind(ty: u16) -> u16 {
        (ty >> 4) & 0x1F
    }

    fn element_size(&self, f: Field) -> Result<usize> {
        Ok(match Self::kind(f.ty) {
            0 | 2 => self.complex(f.reference as usize)?.size as usize,
            0xA..=0xC => 1,
            0xD | 0xE => 2,
            0x11 | 0x12 | 0x14 => 8,
            0x15 => 16,
            0x16 => 20,
            _ => 4,
        })
    }

    fn read_field(&self, f: Field, at: usize) -> Result<Value> {
        let d = self.d;
        Ok(match Self::kind(f.ty) {
            // Kind 0 is the inherited base struct; layout matches kind 2.
            0 | 2 => self.read_complex(f.reference as usize, at)?,
            3 => match u32_at(d, at)? {
                0 => Value::Null,
                v if v & 0x8000_0000 != 0 => Value::Import((v & 0x7FFF_FFFF) as usize),
                v => Value::Instance(v as usize),
            },
            4 => {
                let (offset, count, complex) = self.arrays[u32_at(d, at)? as usize];
                let c = self.complex(complex as usize)?;
                let member = self.fields[c.field_start as usize];
                let size = self.element_size(member)?;
                let base = self.arrays_at + offset as usize;
                Value::Array((0..count as usize).map(|i| self.read_field(member, base + i * size)).collect::<Result<_>>()?)
            }
            7 => match u32_at(d, at)? {
                u32::MAX => Value::String(None),
                off => {
                    let s = &d[self.strings_at + off as usize..];
                    let n = s.iter().position(|&b| b == 0).unwrap_or(s.len());
                    Value::String(Some(String::from_utf8_lossy(&s[..n]).into_owned()))
                }
            },
            8 => {
                let v = u32_at(d, at)? as i64;
                Value::Enum(v, self.enum_member(f.reference as usize, v))
            }
            9 | 0x10 => Value::Int(u32_at(d, at)? as i64),
            0xF => Value::Int(u32_at(d, at)? as i32 as i64),
            0xB => Value::Int(d[at] as i8 as i64),
            0xC => Value::Int(d[at] as i64),
            0xD => Value::Int(i16::from_le_bytes([d[at], d[at + 1]]) as i64),
            0xE => Value::Int(u16::from_le_bytes([d[at], d[at + 1]]) as i64),
            0x11 | 0x12 => Value::Int(i64::from_le_bytes(d[at..at + 8].try_into()?)),
            0x13 => Value::Float(f32::from_le_bytes(d[at..at + 4].try_into()?) as f64),
            0x14 => Value::Float(f64::from_le_bytes(d[at..at + 8].try_into()?)),
            0xA => Value::Bool(d[at] != 0),
            0x15 => Value::Guid(guid_at(d, at)?),
            0x16 => {
                ensure!(at + 20 <= d.len(), "EBX field out of range");
                Value::Bytes(d[at..at + 20].to_vec())
            }
            k => bail!("unsupported EBX field kind {k:#x}"),
        })
    }
}

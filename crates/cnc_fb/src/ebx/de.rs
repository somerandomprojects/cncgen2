//! serde `Deserializer` over parsed EBX values, so assets can be read into `#[derive(Deserialize)]`
//! structs.
//!
//! - Struct fields keep their EBX names; use `#[serde(rename_all = "PascalCase")]` (plus `rename`
//!   for odd names like `FactionID`). Fields inherited from base classes (`$`) are flattened, so a
//!   struct can declare fields from any ancestor. Unknown fields are ignored.
//! - The class name is the pseudo-field `$type` (`#[serde(rename = "$type")] ty: String`).
//! - Pointers deserialize into [`Ref`]; `Option<Ref>` maps null to `None`.
//! - Enums deserialize as their number (integer fields), member name (`String` fields), or a Rust
//!   enum whose variants are named like the members (e.g. `UnitCategory_Infantry`).
//! - GUIDs/SHA1s deserialize as byte arrays (`[u8; 16]`, `Vec<u8>`).

use std::fmt;

use serde::de::value::{SeqDeserializer, StrDeserializer};
use serde::de::{self, DeserializeOwned, DeserializeSeed, IntoDeserializer, MapAccess, SeqAccess, Visitor};
use serde::{Deserialize, Deserializer};

use super::{BASE_FIELD, Ebx, Instance, Value};
use crate::fb::Guid;

#[derive(Debug, Clone)]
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

/// A pointer field: null, an instance in the same file (0-based index into `Ebx::instances`), or an
/// instance in another file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Ref {
    #[default]
    Null,
    Instance(usize),
    Import {
        file: Guid,
        instance: Guid,
    },
}

impl Ref {
    pub fn is_null(&self) -> bool {
        matches!(self, Ref::Null)
    }

    /// File GUID of an import, to look the asset up by name.
    pub fn file(&self) -> Option<&Guid> {
        match self {
            Ref::Import { file, .. } => Some(file),
            _ => None,
        }
    }
}

pub fn from_value<T: DeserializeOwned>(ebx: &Ebx, value: &Value) -> Result<T, Error> {
    T::deserialize(De { ebx, v: value })
}

pub fn from_instance<T: DeserializeOwned>(ebx: &Ebx, instance: &Instance) -> Result<T, Error> {
    from_value(ebx, &instance.value)
}

impl Ebx {
    /// The instance an in-file reference points at.
    pub fn resolve(&self, r: &Ref) -> Option<&Instance> {
        match r {
            Ref::Instance(i) => self.instances.get(*i),
            _ => None,
        }
    }

    /// Deserializes the instance an in-file reference points at.
    pub fn read_ref<T: DeserializeOwned>(&self, r: &Ref) -> Option<Result<T, Error>> {
        self.resolve(r).map(|i| from_instance(self, i))
    }

    /// Deserializes every instance of one class.
    pub fn read_all<'a, T: DeserializeOwned + 'a>(&'a self, type_name: &'a str) -> impl Iterator<Item = Result<T, Error>> + 'a {
        self.instances_of(type_name).map(|i| from_instance(self, i))
    }

    /// Deserializes the first instance of one class, if any.
    pub fn read_first<T: DeserializeOwned>(&self, type_name: &str) -> Option<Result<T, Error>> {
        self.instances_of(type_name).next().map(|i| from_instance(self, i))
    }
}

#[derive(Clone, Copy)]
struct De<'a> {
    ebx: &'a Ebx,
    v: &'a Value,
}

const REF_KIND: &str = "$ref";

impl<'de> Deserializer<'de> for De<'_> {
    type Error = Error;

    fn deserialize_any<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        match self.v {
            Value::Struct(_) => visitor.visit_map(StructAccess::new(self.ebx, self.v)),
            Value::Array(items) => visitor.visit_seq(Seq { ebx: self.ebx, items: items.iter() }),
            Value::Import(_) | Value::Instance(_) | Value::Null => visitor.visit_map(RefAccess::new(self.ebx, self.v)),
            Value::String(Some(s)) => visitor.visit_str(s),
            Value::String(None) => visitor.visit_none(),
            Value::Int(v) | Value::Enum(v, _) => visitor.visit_i64(*v),
            Value::Float(v) => visitor.visit_f64(*v),
            Value::Bool(v) => visitor.visit_bool(*v),
            Value::Guid(g) => visitor.visit_seq(SeqDeserializer::<_, Error>::new(g.iter().copied())),
            Value::Bytes(b) => visitor.visit_seq(SeqDeserializer::<_, Error>::new(b.iter().copied())),
        }
    }

    fn deserialize_option<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        match self.v {
            Value::Null | Value::String(None) => visitor.visit_none(),
            _ => visitor.visit_some(self),
        }
    }

    fn deserialize_string<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        match self.v {
            Value::Enum(_, Some(name)) => visitor.visit_str(name),
            Value::Enum(v, None) | Value::Int(v) => visitor.visit_string(v.to_string()),
            Value::String(None) => visitor.visit_str(""),
            _ => self.deserialize_any(visitor),
        }
    }

    fn deserialize_str<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        self.deserialize_string(visitor)
    }

    fn deserialize_enum<V: Visitor<'de>>(self, _name: &'static str, _variants: &'static [&'static str], visitor: V) -> Result<V::Value, Error> {
        match self.v {
            Value::Enum(_, Some(name)) => visitor.visit_enum(IntoDeserializer::<Error>::into_deserializer(name.as_str())),
            Value::String(Some(s)) => visitor.visit_enum(IntoDeserializer::<Error>::into_deserializer(s.as_str())),
            _ => Err(de::Error::custom("expected an EBX enum")),
        }
    }

    fn deserialize_i64<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        match self.v {
            Value::Float(v) => visitor.visit_i64(*v as i64),
            _ => self.deserialize_any(visitor),
        }
    }

    fn deserialize_f64<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        match self.v {
            Value::Int(v) | Value::Enum(v, _) => visitor.visit_f64(*v as f64),
            _ => self.deserialize_any(visitor),
        }
    }

    fn deserialize_newtype_struct<V: Visitor<'de>>(self, _name: &'static str, visitor: V) -> Result<V::Value, Error> {
        visitor.visit_newtype_struct(self)
    }

    fn deserialize_ignored_any<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        visitor.visit_unit()
    }

    // Integer and float hints share the coercing paths above.
    fn deserialize_i8<V: Visitor<'de>>(self, v: V) -> Result<V::Value, Error> {
        self.deserialize_i64(v)
    }
    fn deserialize_i16<V: Visitor<'de>>(self, v: V) -> Result<V::Value, Error> {
        self.deserialize_i64(v)
    }
    fn deserialize_i32<V: Visitor<'de>>(self, v: V) -> Result<V::Value, Error> {
        self.deserialize_i64(v)
    }
    fn deserialize_u8<V: Visitor<'de>>(self, v: V) -> Result<V::Value, Error> {
        self.deserialize_i64(v)
    }
    fn deserialize_u16<V: Visitor<'de>>(self, v: V) -> Result<V::Value, Error> {
        self.deserialize_i64(v)
    }
    fn deserialize_u32<V: Visitor<'de>>(self, v: V) -> Result<V::Value, Error> {
        self.deserialize_i64(v)
    }
    fn deserialize_u64<V: Visitor<'de>>(self, v: V) -> Result<V::Value, Error> {
        self.deserialize_i64(v)
    }
    fn deserialize_f32<V: Visitor<'de>>(self, v: V) -> Result<V::Value, Error> {
        self.deserialize_f64(v)
    }

    serde::forward_to_deserialize_any! {
        bool i128 u128 char bytes byte_buf unit unit_struct seq tuple tuple_struct map struct identifier
    }
}

struct Seq<'a, I> {
    ebx: &'a Ebx,
    items: I,
}

impl<'de, 'a, I: Iterator<Item = &'a Value>> SeqAccess<'de> for Seq<'a, I> {
    type Error = Error;

    fn next_element_seed<T: DeserializeSeed<'de>>(&mut self, seed: T) -> Result<Option<T::Value>, Error> {
        self.items.next().map(|v| seed.deserialize(De { ebx: self.ebx, v })).transpose()
    }
}

/// Struct fields with inherited base fields flattened in; the most-derived declaration wins.
struct StructAccess<'a> {
    ebx: &'a Ebx,
    fields: Vec<(&'a str, &'a Value)>,
    pos: usize,
}

impl<'a> StructAccess<'a> {
    fn new(ebx: &'a Ebx, v: &'a Value) -> Self {
        let mut fields = Vec::new();
        let mut current = Some(v);
        while let Some(Value::Struct(own)) = current {
            current = None;
            for (k, v) in own {
                if k == BASE_FIELD {
                    current = Some(v);
                } else if !fields.iter().any(|(seen, _)| *seen == k.as_str()) {
                    fields.push((k.as_str(), v));
                }
            }
        }
        StructAccess { ebx, fields, pos: 0 }
    }
}

impl<'de> MapAccess<'de> for StructAccess<'_> {
    type Error = Error;

    fn next_key_seed<K: DeserializeSeed<'de>>(&mut self, seed: K) -> Result<Option<K::Value>, Error> {
        let Some((key, _)) = self.fields.get(self.pos) else { return Ok(None) };
        seed.deserialize(StrDeserializer::<Error>::new(key)).map(Some)
    }

    fn next_value_seed<V: DeserializeSeed<'de>>(&mut self, seed: V) -> Result<V::Value, Error> {
        let (_, v) = self.fields[self.pos];
        self.pos += 1;
        seed.deserialize(De { ebx: self.ebx, v })
    }
}

enum RefField {
    Kind(&'static str),
    Index(u64),
    Guid(&'static str, Guid),
}

/// Presents a pointer as `{ "$ref": kind, index | file + instance }` for [`Ref`]'s visitor.
struct RefAccess {
    entries: Vec<RefField>,
    pos: usize,
    value_pending: bool,
}

impl RefAccess {
    fn new(ebx: &Ebx, v: &Value) -> Self {
        let entries = match v {
            // EBX instance pointers are 1-based.
            Value::Instance(i) if *i > 0 => vec![RefField::Kind("instance"), RefField::Index(*i as u64 - 1)],
            Value::Import(i) => match ebx.imports.get(*i) {
                Some((file, instance)) => {
                    vec![RefField::Kind("import"), RefField::Guid("file", *file), RefField::Guid("instance", *instance)]
                }
                None => vec![RefField::Kind("null")],
            },
            _ => vec![RefField::Kind("null")],
        };
        RefAccess { entries, pos: 0, value_pending: false }
    }
}

impl<'de> MapAccess<'de> for RefAccess {
    type Error = Error;

    fn next_key_seed<K: DeserializeSeed<'de>>(&mut self, seed: K) -> Result<Option<K::Value>, Error> {
        let Some(entry) = self.entries.get(self.pos) else { return Ok(None) };
        let key = match entry {
            RefField::Kind(_) => REF_KIND,
            RefField::Index(_) => "index",
            RefField::Guid(name, _) => name,
        };
        self.value_pending = true;
        seed.deserialize(StrDeserializer::<Error>::new(key)).map(Some)
    }

    fn next_value_seed<V: DeserializeSeed<'de>>(&mut self, seed: V) -> Result<V::Value, Error> {
        debug_assert!(self.value_pending);
        self.value_pending = false;
        let entry = &self.entries[self.pos];
        self.pos += 1;
        match entry {
            RefField::Kind(kind) => seed.deserialize(StrDeserializer::<Error>::new(kind)),
            RefField::Index(i) => seed.deserialize(IntoDeserializer::<Error>::into_deserializer(*i)),
            RefField::Guid(_, g) => seed.deserialize(SeqDeserializer::<_, Error>::new(g.iter().copied())),
        }
    }
}

impl<'de> Deserialize<'de> for Ref {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct RefVisitor;

        impl<'de> Visitor<'de> for RefVisitor {
            type Value = Ref;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("an EBX pointer")
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Ref, A::Error> {
                let (mut kind, mut index, mut file, mut instance) = (None::<String>, None::<usize>, None::<Guid>, None::<Guid>);
                while let Some(key) = map.next_key::<String>()? {
                    match key.as_str() {
                        REF_KIND => kind = Some(map.next_value()?),
                        "index" => index = Some(map.next_value()?),
                        "file" => file = Some(map.next_value()?),
                        "instance" => instance = Some(map.next_value()?),
                        _ => {
                            map.next_value::<de::IgnoredAny>()?;
                        }
                    }
                }
                match (kind.as_deref(), index, file, instance) {
                    (Some("instance"), Some(i), _, _) => Ok(Ref::Instance(i)),
                    (Some("import"), _, Some(file), Some(instance)) => Ok(Ref::Import { file, instance }),
                    (Some("null"), ..) => Ok(Ref::Null),
                    _ => Err(de::Error::custom("malformed EBX pointer")),
                }
            }

            fn visit_none<E: de::Error>(self) -> Result<Ref, E> {
                Ok(Ref::Null)
            }

            fn visit_unit<E: de::Error>(self) -> Result<Ref, E> {
                Ok(Ref::Null)
            }
        }

        deserializer.deserialize_any(RefVisitor)
    }
}

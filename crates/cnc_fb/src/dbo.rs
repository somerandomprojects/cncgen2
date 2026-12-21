//! Serde deserializer for Frostbite's binary DbObject format (TOCs and bundle manifests).
//!
//! Each value is a type byte (low 5 bits type, bit 7 = unnamed), an optional NUL-terminated
//! name, then the payload. Objects and lists carry a LEB128 byte size and end with a 0 type.

use std::fmt;

use serde::de::{self, DeserializeOwned, DeserializeSeed, IntoDeserializer, MapAccess, SeqAccess, Visitor};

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

type Result<T> = std::result::Result<T, Error>;

pub fn from_slice<T: DeserializeOwned>(data: &[u8]) -> Result<T> {
    let mut de = Deserializer { data, pos: 0 };
    let ty = de.header()?.ok_or_else(|| Error("empty DbObject".into()))?;
    T::deserialize(ValueDe { de: &mut de, ty })
}

const LIST: u8 = 0x01;
const OBJECT: u8 = 0x02;
const BOOL: u8 = 0x06;
const STRING: u8 = 0x07;
const INT32: u8 = 0x08;
const INT64: u8 = 0x09;
const FLOAT32: u8 = 0x0B;
const FLOAT64: u8 = 0x0C;
const GUID: u8 = 0x0F;
const SHA1: u8 = 0x10;
const BLOB: u8 = 0x13;

struct Deserializer<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Deserializer<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        let end = self.pos + n;
        let s = self.data.get(self.pos..end).ok_or_else(|| Error(format!("DbObject truncated at {}", self.pos)))?;
        self.pos = end;
        Ok(s)
    }

    fn leb(&mut self) -> Result<usize> {
        let mut v = 0usize;
        let mut shift = 0;
        loop {
            let b = self.take(1)?[0];
            v |= ((b & 0x7F) as usize) << shift;
            shift += 7;
            if b & 0x80 == 0 {
                return Ok(v);
            }
        }
    }

    /// Reads a value header, skipping its name. `None` is the end-of-container marker.
    fn header(&mut self) -> Result<Option<u8>> {
        Ok(self.named_header()?.map(|(ty, _)| ty))
    }

    fn named_header(&mut self) -> Result<Option<(u8, &'a str)>> {
        let h = self.take(1)?[0];
        let ty = h & 0x1F;
        if ty == 0 {
            return Ok(None);
        }
        let name = if h & 0x80 != 0 {
            ""
        } else {
            let rest = &self.data[self.pos..];
            let n = rest.iter().position(|&b| b == 0).ok_or_else(|| Error("unterminated name".into()))?;
            self.pos += n + 1;
            std::str::from_utf8(&rest[..n]).map_err(|e| Error(e.to_string()))?
        };
        Ok(Some((ty, name)))
    }

    fn bytes(&mut self, ty: u8) -> Result<Option<&'a [u8]>> {
        Ok(match ty {
            GUID => Some(self.take(16)?),
            SHA1 => Some(self.take(20)?),
            BLOB => {
                let n = self.leb()?;
                Some(self.take(n)?)
            }
            _ => None,
        })
    }
}

/// A value whose header has already been read.
struct ValueDe<'a, 'b> {
    de: &'b mut Deserializer<'a>,
    ty: u8,
}

impl<'de> de::Deserializer<'de> for ValueDe<'_, '_> {
    type Error = Error;

    fn deserialize_any<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value> {
        let de = self.de;
        match self.ty {
            LIST | OBJECT => {
                let size = de.leb()?;
                let end = de.pos + size;
                let value =
                    if self.ty == LIST { visitor.visit_seq(Items { de, end })? } else { visitor.visit_map(Fields { de, end, pending: None })? };
                de.pos = end;
                Ok(value)
            }
            BOOL => visitor.visit_bool(de.take(1)?[0] != 0),
            STRING => {
                let n = de.leb()?;
                let raw = de.take(n)?;
                let raw = raw.strip_suffix(&[0]).unwrap_or(raw);
                visitor.visit_string(String::from_utf8_lossy(raw).into_owned())
            }
            INT32 => visitor.visit_i32(i32::from_le_bytes(de.take(4)?.try_into().unwrap())),
            INT64 => visitor.visit_i64(i64::from_le_bytes(de.take(8)?.try_into().unwrap())),
            FLOAT32 => visitor.visit_f32(f32::from_le_bytes(de.take(4)?.try_into().unwrap())),
            FLOAT64 => visitor.visit_f64(f64::from_le_bytes(de.take(8)?.try_into().unwrap())),
            ty => match de.bytes(ty)? {
                Some(b) => visitor.visit_bytes(b),
                None => Err(Error(format!("unknown DbObject type {ty:#x} at {}", de.pos))),
            },
        }
    }

    /// Byte payloads (GUID, SHA1, blob) also deserialize into `[u8; N]` and `Vec<u8>`.
    fn deserialize_seq<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value> {
        match self.de.bytes(self.ty)? {
            Some(b) => visitor.visit_seq(b.iter().copied().map(u8::into_deserializer).collect::<Vec<_>>().into_deserializer()),
            None => self.deserialize_any(visitor),
        }
    }

    fn deserialize_tuple<V: Visitor<'de>>(self, _len: usize, visitor: V) -> Result<V::Value> {
        self.deserialize_seq(visitor)
    }

    fn deserialize_option<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value> {
        visitor.visit_some(self)
    }

    serde::forward_to_deserialize_any! {
        bool i8 i16 i32 i64 i128 u8 u16 u32 u64 u128 f32 f64 char str string bytes byte_buf unit
        unit_struct newtype_struct tuple_struct map struct enum identifier ignored_any
    }
}

struct Items<'a, 'b> {
    de: &'b mut Deserializer<'a>,
    end: usize,
}

impl<'de> SeqAccess<'de> for Items<'_, '_> {
    type Error = Error;

    fn next_element_seed<T: DeserializeSeed<'de>>(&mut self, seed: T) -> Result<Option<T::Value>> {
        if self.de.pos >= self.end {
            return Ok(None);
        }
        match self.de.header()? {
            Some(ty) => seed.deserialize(ValueDe { de: self.de, ty }).map(Some),
            None => Ok(None),
        }
    }
}

struct Fields<'a, 'b> {
    de: &'b mut Deserializer<'a>,
    end: usize,
    pending: Option<u8>,
}

impl<'de> MapAccess<'de> for Fields<'_, '_> {
    type Error = Error;

    fn next_key_seed<K: DeserializeSeed<'de>>(&mut self, seed: K) -> Result<Option<K::Value>> {
        if self.de.pos >= self.end {
            return Ok(None);
        }
        match self.de.named_header()? {
            Some((ty, name)) => {
                self.pending = Some(ty);
                seed.deserialize(name.into_deserializer()).map(Some)
            }
            None => Ok(None),
        }
    }

    fn next_value_seed<V: DeserializeSeed<'de>>(&mut self, seed: V) -> Result<V::Value> {
        let ty = self.pending.take().ok_or_else(|| Error("value without key".into()))?;
        seed.deserialize(ValueDe { de: self.de, ty })
    }
}

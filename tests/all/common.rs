//! Encoders for building synthetic Frostbite data in tests, written from the format descriptions
//! (not from the readers under test).
#![allow(dead_code)]

/// A DbObject value. Layout: type byte (low 5 bits type, bit 7 set = unnamed), NUL-terminated name
/// when named, payload. Lists/objects carry a LEB128 size of their contents including the
/// terminating 0 byte; strings and blobs carry a LEB128 length.
pub enum Dbo {
    List(Vec<Dbo>),
    Object(Vec<(&'static str, Dbo)>),
    Bool(bool),
    String(&'static str),
    I32(i32),
    I64(i64),
    F32(f32),
    F64(f64),
    Guid([u8; 16]),
    Sha1([u8; 20]),
    Blob(Vec<u8>),
}

pub fn leb(mut v: usize, out: &mut Vec<u8>) {
    loop {
        let b = (v & 0x7F) as u8;
        v >>= 7;
        if v == 0 {
            out.push(b);
            return;
        }
        out.push(b | 0x80);
    }
}

impl Dbo {
    /// Encodes a top-level (unnamed) value.
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::new();
        self.write(None, &mut out);
        out
    }

    fn write(&self, name: Option<&str>, out: &mut Vec<u8>) {
        let ty: u8 = match self {
            Dbo::List(_) => 0x01,
            Dbo::Object(_) => 0x02,
            Dbo::Bool(_) => 0x06,
            Dbo::String(_) => 0x07,
            Dbo::I32(_) => 0x08,
            Dbo::I64(_) => 0x09,
            Dbo::F32(_) => 0x0B,
            Dbo::F64(_) => 0x0C,
            Dbo::Guid(_) => 0x0F,
            Dbo::Sha1(_) => 0x10,
            Dbo::Blob(_) => 0x13,
        };
        match name {
            Some(n) => {
                out.push(ty);
                out.extend_from_slice(n.as_bytes());
                out.push(0);
            }
            None => out.push(ty | 0x80),
        }
        match self {
            Dbo::List(items) => {
                let mut body = Vec::new();
                items.iter().for_each(|i| i.write(None, &mut body));
                body.push(0);
                leb(body.len(), out);
                out.extend(body);
            }
            Dbo::Object(fields) => {
                let mut body = Vec::new();
                fields.iter().for_each(|(k, v)| v.write(Some(k), &mut body));
                body.push(0);
                leb(body.len(), out);
                out.extend(body);
            }
            Dbo::Bool(b) => out.push(*b as u8),
            Dbo::String(s) => {
                leb(s.len() + 1, out);
                out.extend_from_slice(s.as_bytes());
                out.push(0);
            }
            Dbo::I32(v) => out.extend(v.to_le_bytes()),
            Dbo::I64(v) => out.extend(v.to_le_bytes()),
            Dbo::F32(v) => out.extend(v.to_le_bytes()),
            Dbo::F64(v) => out.extend(v.to_le_bytes()),
            Dbo::Guid(g) => out.extend(g),
            Dbo::Sha1(s) => out.extend(s),
            Dbo::Blob(b) => {
                leb(b.len(), out);
                out.extend(b);
            }
        }
    }
}

/// One Frostbite compression block: big-endian (uncompressed size, packed), then the payload.
/// `packed` holds the compression type in its high 16 bits (0x70 stored, 0x270 zlib) and the
/// payload size in its low 16 bits.
pub fn stored_block(data: &[u8]) -> Vec<u8> {
    let mut out = (data.len() as u32).to_be_bytes().to_vec();
    out.extend((0x0070_0000u32 | data.len() as u32).to_be_bytes());
    out.extend(data);
    out
}

pub fn zlib(data: &[u8]) -> Vec<u8> {
    use std::io::Write;
    let mut z = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
    z.write_all(data).unwrap();
    z.finish().unwrap()
}

pub fn zlib_block(data: &[u8]) -> Vec<u8> {
    let z = zlib(data);
    let mut out = (data.len() as u32).to_be_bytes().to_vec();
    out.extend((0x0270_0000u32 | z.len() as u32).to_be_bytes());
    out.extend(z);
    out
}

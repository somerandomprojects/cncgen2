//! Read-only access to the Frostbite 2 data of C&C (2013): encrypted TOCs, superbundles,
//! the CAS catalog and compressed CAS payloads.

use std::collections::HashMap;
use std::fs::File;
use std::io::{Cursor, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use anyhow::{Context, Result, bail, ensure};
use binrw::{BinRead, BinReaderExt, binread, helpers::until_eof};
use serde::{Deserialize, Serialize};

use crate::dbo;

pub type Sha1 = [u8; 20];
pub type Guid = [u8; 16];

/// Superbundle table of contents.
#[derive(Deserialize)]
struct Toc {
    #[serde(default)]
    bundles: Vec<BundleRef>,
    #[serde(default)]
    chunks: Vec<TocChunk>,
    #[serde(default)]
    cas: bool,
}

#[derive(Deserialize)]
struct BundleRef {
    offset: u64,
    size: u64,
}

/// TOC-level chunk: in CAS (`sha1`) or stored raw inside the superbundle (`offset`/`size`).
#[derive(Deserialize)]
struct TocChunk {
    id: Guid,
    sha1: Option<Sha1>,
    offset: Option<u64>,
    size: Option<u64>,
}

/// Bundle manifest inside a CAS superbundle.
#[derive(Deserialize)]
struct Bundle {
    #[serde(default)]
    ebx: Vec<BundleEbx>,
    #[serde(default)]
    res: Vec<BundleRes>,
    #[serde(default)]
    chunks: Vec<BundleChunk>,
}

#[derive(Deserialize)]
struct BundleEbx {
    name: String,
    sha1: Sha1,
}

#[derive(Deserialize)]
struct BundleRes {
    name: String,
    sha1: Sha1,
    #[serde(rename = "resType", default)]
    res_type: i64,
    #[serde(rename = "resMeta")]
    res_meta: Option<[u8; 16]>,
    /// Small resources are stored inline, still block-compressed.
    idata: Option<Vec<u8>>,
}

#[derive(Deserialize)]
struct BundleChunk {
    id: Guid,
    sha1: Sha1,
}

#[binread]
#[br(little, magic = b"NyanNyanNyanNyan")]
struct CasCatalog {
    #[br(parse_with = until_eof)]
    entries: Vec<CasEntry>,
}

#[binread]
#[br(little)]
#[derive(Clone, Copy, Serialize, Deserialize)]
struct CasEntry {
    sha1: Sha1,
    offset: u32,
    size: u32,
    cas: u32,
}

/// TOCs with this magic are XOR-obfuscated with a 257-byte key.
#[binread]
#[br(little, magic = b"\x00\xD1\xCE\x00")]
struct ObfuscatedToc {
    #[br(pad_before = 0x124)]
    key: [u8; 257],
    #[br(pad_before = 3, parse_with = until_eof)]
    body: Vec<u8>,
}

fn read_toc(path: &Path) -> Result<Vec<u8>> {
    let d = std::fs::read(path)?;
    match ObfuscatedToc::read(&mut Cursor::new(&d)) {
        Ok(toc) => Ok(toc.body.iter().enumerate().map(|(i, b)| b ^ toc.key[i % 257] ^ 0x7B).collect()),
        Err(e) if e.is_eof() => bail!("short TOC {}", path.display()),
        Err(_) => Ok(d),
    }
}

#[binread]
#[br(big)]
struct BlockHeader {
    uncompressed: u32,
    /// Compression type in the high 16 bits (0x70 stored, 0x270 zlib); 0 means the whole word is the zlib size.
    packed: u32,
}

/// Block geometry: (compressed payload size, stored uncompressed).
fn block_layout(h: &BlockHeader) -> Option<(usize, bool)> {
    match h.packed >> 16 {
        0x70 => Some((h.uncompressed as usize, true)),
        0x270 => Some(((h.packed & 0xFFFF) as usize, false)),
        // A whole-word size; a full 64 KiB block (stored raw because zlib did not help) reads as type 1.
        0 | 1 => Some((h.packed as usize, false)),
        _ => None,
    }
}

/// Some CAS entries (e.g. audio streams) are stored raw with no marker in the bundle; a buffer
/// is block-compressed only if its block headers are all valid and tile it exactly.
fn is_block_stream(data: &[u8]) -> bool {
    let mut r = Cursor::new(data);
    while (r.position() as usize) < data.len() {
        let Ok(h) = r.read_be::<BlockHeader>() else { return false };
        let Some((size, _)) = block_layout(&h) else { return false };
        r.set_position(r.position() + size as u64);
    }
    r.position() as usize == data.len()
}

/// Frostbite block compression: a sequence of (header, payload) blocks.
pub fn decompress(data: &[u8]) -> Result<Vec<u8>> {
    let mut out = Vec::new();
    let mut r = Cursor::new(data);
    while (r.position() as usize) < data.len() {
        let h: BlockHeader = r.read_be().context("truncated block header")?;
        let size = h.uncompressed as usize;
        let Some((csize, stored)) = block_layout(&h) else { bail!("unknown compression {:#x}", h.packed >> 16) };
        let at = r.position() as usize;
        let block = data.get(at..at + csize).context("truncated block")?;
        r.set_position((at + csize) as u64);
        if !stored && block.first() == Some(&0x78) && csize != size {
            let start = out.len();
            flate2::read::ZlibDecoder::new(block).read_to_end(&mut out)?;
            ensure!(out.len() - start == size, "zlib size mismatch");
        } else {
            out.extend_from_slice(block);
        }
    }
    Ok(out)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ResEntry {
    pub sha1: Sha1,
    pub res_type: u32,
    pub meta: [u8; 16],
    #[serde(with = "serde_bytes")]
    pub inline: Option<Vec<u8>>,
}

/// Where every asset of a data directory lives; built from the TOCs, or restored from a cache.
#[derive(Default, Serialize, Deserialize)]
pub struct ArchiveIndex {
    catalog: HashMap<Sha1, CasEntry>,
    res: HashMap<String, ResEntry>,
    ebx: HashMap<String, Sha1>,
    chunks: HashMap<Guid, Sha1>,
    /// Chunks stored uncompressed inside a superbundle file (e.g. localized audio in Loc/en.sb):
    /// (sb path, offset, size).
    sb_chunks: HashMap<Guid, (PathBuf, u64, usize)>,
}

pub struct Archive {
    data_dir: PathBuf,
    catalog: HashMap<Sha1, CasEntry>,
    pub res: HashMap<String, ResEntry>,
    pub ebx: HashMap<String, Sha1>,
    chunks: HashMap<Guid, Sha1>,
    sb_chunks: HashMap<Guid, (PathBuf, u64, usize)>,
    cas_files: Mutex<HashMap<u32, File>>,
}

pub const RES_MESH_SET: u32 = 0x49B1_56D4;
pub const RES_TEXTURE: u32 = 0x5C49_54A6;

impl ArchiveIndex {
    /// Reads `cas.cat` and every shipping TOC/superbundle under `Win32`.
    pub fn build(data_dir: &Path) -> Result<Self> {
        let cat = std::fs::read(data_dir.join("cas.cat")).context("reading cas.cat")?;
        let catalog = CasCatalog::read(&mut Cursor::new(cat)).context("parsing cas.cat")?.entries.into_iter().map(|e| (e.sha1, e)).collect();
        let mut index = ArchiveIndex { catalog, res: HashMap::new(), ebx: HashMap::new(), chunks: HashMap::new(), sb_chunks: HashMap::new() };
        let mut tocs = Vec::new();
        collect_tocs(&data_dir.join("Win32"), &mut tocs)?;
        for toc in tocs {
            index.index_superbundle(&toc).with_context(|| format!("indexing {}", toc.display()))?;
        }
        Ok(index)
    }

    fn index_superbundle(&mut self, toc_path: &Path) -> Result<()> {
        let toc: Toc = dbo::from_slice(&read_toc(toc_path)?)?;
        let sb_path = toc_path.with_extension("sb");
        for c in toc.chunks {
            match (c.sha1, c.offset, c.size) {
                (Some(sha1), ..) => {
                    self.chunks.entry(c.id).or_insert(sha1);
                }
                (None, Some(offset), Some(size)) => {
                    self.sb_chunks.entry(c.id).or_insert((sb_path.clone(), offset, size as usize));
                }
                _ => {}
            }
        }
        if toc.bundles.is_empty() {
            return Ok(());
        }
        ensure!(toc.cas, "non-CAS superbundles are not supported");
        let sb = std::fs::read(&sb_path)?;
        for b in toc.bundles {
            let raw = sb.get(b.offset as usize..(b.offset + b.size) as usize).context("bundle out of range")?;
            let bundle: Bundle = dbo::from_slice(raw)?;
            for e in bundle.ebx {
                self.ebx.entry(e.name).or_insert(e.sha1);
            }
            for r in bundle.res {
                self.res.entry(r.name).or_insert(ResEntry {
                    sha1: r.sha1,
                    // Stored as a signed int; the type IDs are hashes.
                    res_type: r.res_type as u32,
                    meta: r.res_meta.unwrap_or_default(),
                    inline: r.idata,
                });
            }
            for c in bundle.chunks {
                self.chunks.entry(c.id).or_insert(c.sha1);
            }
        }
        Ok(())
    }
}

impl Archive {
    pub fn open(data_dir: impl Into<PathBuf>) -> Result<Self> {
        let data_dir = data_dir.into();
        let index = ArchiveIndex::build(&data_dir)?;
        Ok(Archive::with_index(data_dir, index))
    }

    /// An archive over `data_dir` using a previously built index.
    pub fn with_index(data_dir: impl Into<PathBuf>, index: ArchiveIndex) -> Self {
        let ArchiveIndex { catalog, res, ebx, chunks, sb_chunks } = index;
        Archive { data_dir: data_dir.into(), catalog, res, ebx, chunks, sb_chunks, cas_files: Mutex::new(HashMap::new()) }
    }

    fn read_cas(&self, sha1: &Sha1) -> Result<Vec<u8>> {
        let &CasEntry { cas, offset: off, size, .. } = self.catalog.get(sha1).context("sha1 missing from cas.cat")?;
        let mut files = self.cas_files.lock().unwrap();
        let f = match files.entry(cas) {
            std::collections::hash_map::Entry::Occupied(e) => e.into_mut(),
            std::collections::hash_map::Entry::Vacant(e) => e.insert(File::open(self.data_dir.join(format!("cas_{cas:02}.cas")))?),
        };
        f.seek(SeekFrom::Start(off as u64))?;
        let mut buf = vec![0; size as usize];
        f.read_exact(&mut buf)?;
        if is_block_stream(&buf) { decompress(&buf) } else { Ok(buf) }
    }

    pub fn read_res(&self, name: &str) -> Result<(&ResEntry, Vec<u8>)> {
        let e = self.res.get(name).with_context(|| format!("res {name} not found"))?;
        let data = match &e.inline {
            Some(d) => decompress(d)?,
            None => self.read_cas(&e.sha1)?,
        };
        Ok((e, data))
    }

    pub fn read_ebx(&self, name: &str) -> Result<Vec<u8>> {
        let sha1 = self.ebx.get(name).with_context(|| format!("ebx {name} not found"))?;
        self.read_cas(sha1)
    }

    pub fn read_chunk(&self, id: &Guid) -> Result<Vec<u8>> {
        if let Some(sha1) = self.chunks.get(id) {
            return self.read_cas(sha1);
        }
        let (path, off, size) = self.sb_chunks.get(id).context("chunk not found")?;
        let mut f = File::open(path)?;
        f.seek(SeekFrom::Start(*off))?;
        let mut buf = vec![0; *size];
        f.read_exact(&mut buf)?;
        if is_block_stream(&buf) { decompress(&buf) } else { Ok(buf) }
    }

    pub fn has_chunk(&self, id: &Guid) -> bool {
        self.chunks.contains_key(id) || self.sb_chunks.contains_key(id)
    }
}

fn collect_tocs(dir: &Path, out: &mut Vec<PathBuf>) -> Result<()> {
    for entry in std::fs::read_dir(dir)? {
        let path = entry?.path();
        if path.is_dir() {
            // Debug superbundles duplicate shipping content.
            if path.file_name().is_some_and(|n| n != "_DEBUG_") {
                collect_tocs(&path, out)?;
            }
        } else if path.extension().is_some_and(|e| e == "toc") {
            out.push(path);
        }
    }
    Ok(())
}

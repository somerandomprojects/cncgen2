//! On-disk cache for expensive decoded game data (archive index, catalog, material database, levels).
//!
//! Entries live under `<OS cache dir>/rts_proto/<identity>/`, where the identity hashes the game
//! data files (size and modification time of `cas.cat` and every TOC/superbundle), the data
//! directory's path and the sources of the decoding crates (`cnc_fb`, `cnc_assets`, hashed by
//! `build.rs`). Changed data or decoders start a fresh cache, so cached values can never be
//! decoded by different code; rebuilding only the game or UI keeps it.
//! `CNC_NO_CACHE` disables it.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use anyhow::Result;
use serde::Serialize;
use serde::de::DeserializeOwned;

/// Bumped when the cache file layout itself changes.
const FORMAT: u32 = 1;
/// Cache directories of other identities unused for this long are removed.
const STALE_AFTER: Duration = Duration::from_secs(7 * 24 * 3600);

pub struct Cache {
    dir: PathBuf,
}

impl Cache {
    /// The cache for `data_dir` under the OS cache directory, or `None` when caching is disabled
    /// or no cache directory is available.
    pub fn open(data_dir: &Path) -> Option<Cache> {
        if std::env::var_os("CNC_NO_CACHE").is_some() {
            return None;
        }
        Cache::open_in(&dirs::cache_dir()?.join("rts_proto"), data_dir)
    }

    /// The cache for `data_dir` under `root`.
    pub fn open_in(root: &Path, data_dir: &Path) -> Option<Cache> {
        let identity = identity(data_dir)?;
        let dir = root.join(format!("{identity:016x}"));
        std::fs::create_dir_all(&dir).ok()?;
        prune(root, &dir);
        Some(Cache { dir })
    }

    /// The cached value for `key`, or `build`'s result, which is then stored. A missing,
    /// unreadable or corrupt entry is rebuilt; failing to store one is not an error.
    pub fn get_or_build<T: Serialize + DeserializeOwned>(&self, key: &str, build: impl FnOnce() -> Result<T>) -> Result<T> {
        let path = self.dir.join(file_name(key));
        if let Some(value) = std::fs::read(&path).ok().and_then(|bytes| decode(&bytes)) {
            return Ok(value);
        }
        let value = build()?;
        if let Ok(bytes) = bincode::serde::encode_to_vec(&value, bincode::config::standard()) {
            // Write then rename, so a crash never leaves a truncated entry behind.
            let tmp = path.with_extension("tmp");
            if std::fs::write(&tmp, bytes).is_ok() {
                let _ = std::fs::rename(&tmp, &path);
            }
        }
        Ok(value)
    }
}

static GLOBAL: std::sync::OnceLock<Option<Cache>> = std::sync::OnceLock::new();

/// Makes `cache` available to loaders that run deep inside the game (e.g. mesh decoding).
/// Only the first call takes effect.
pub fn set_global(cache: Option<Cache>) {
    let _ = GLOBAL.set(cache);
}

/// The process-wide cache set by [`set_global`], if any.
pub fn global() -> Option<&'static Cache> {
    GLOBAL.get().and_then(Option::as_ref)
}

/// Uses the cache when there is one, otherwise just builds.
pub fn cached<T: Serialize + DeserializeOwned>(cache: Option<&Cache>, key: &str, build: impl FnOnce() -> Result<T>) -> Result<T> {
    match cache {
        Some(cache) => cache.get_or_build(key, build),
        None => build(),
    }
}

fn decode<T: DeserializeOwned>(bytes: &[u8]) -> Option<T> {
    let (value, used) = bincode::serde::decode_from_slice(bytes, bincode::config::standard()).ok()?;
    (used == bytes.len()).then_some(value)
}

/// Keys like `level/levels/mp/...` become flat, readable file names.
fn file_name(key: &str) -> String {
    let readable: String = key.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '_' }).collect();
    let mut h = DefaultHasher::new();
    key.hash(&mut h);
    format!("{readable:.80}-{:08x}.bin", h.finish() as u32)
}

/// Hash of everything a cached value depends on: the data files, the data path and the decoders.
fn identity(data_dir: &Path) -> Option<u64> {
    let mut h = DefaultHasher::new();
    FORMAT.hash(&mut h);
    data_dir.canonicalize().ok()?.hash(&mut h);
    let stamp = |path: &Path, h: &mut DefaultHasher| -> Option<()> {
        let meta = std::fs::metadata(path).ok()?;
        path.hash(h);
        meta.len().hash(h);
        meta.modified().ok()?.duration_since(SystemTime::UNIX_EPOCH).ok()?.as_nanos().hash(h);
        Some(())
    };
    env!("CNC_DECODER_HASH").hash(&mut h);
    stamp(&data_dir.join("cas.cat"), &mut h)?;
    let mut files = Vec::new();
    collect(&data_dir.join("Win32"), &mut files);
    files.sort();
    for file in &files {
        stamp(file, &mut h)?;
    }
    Some(h.finish())
}

fn collect(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect(&path, out);
        } else if path.extension().is_some_and(|e| e == "toc" || e == "sb") {
            out.push(path);
        }
    }
}

/// Removes other identities' directories that haven't been used for a while.
fn prune(root: &Path, keep: &Path) {
    let Ok(entries) = std::fs::read_dir(root) else { return };
    for entry in entries.flatten() {
        let path = entry.path();
        let stale = entry.metadata().and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok()).is_some_and(|age| age > STALE_AFTER);
        if path != keep && path.is_dir() && stale {
            let _ = std::fs::remove_dir_all(path);
        }
    }
}

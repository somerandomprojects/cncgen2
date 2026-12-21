//! Hashes the sources of the crates whose decoded values the on-disk cache stores, so a cache
//! is reused across rebuilds of the game and UI but never read by different decoding code.

use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::{Path, PathBuf};

fn main() {
    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).parent().expect("crates dir");
    let mut files = Vec::new();
    for dir in ["cnc_fb/src", "cnc_assets/src"] {
        let dir = crates.join(dir);
        println!("cargo::rerun-if-changed={}", dir.display());
        collect(&dir, &mut files);
    }
    files.sort();
    let mut h = DefaultHasher::new();
    for file in &files {
        file.strip_prefix(crates).unwrap_or(file).hash(&mut h);
        std::fs::read(file).expect("read source").hash(&mut h);
    }
    println!("cargo::rustc-env=CNC_DECODER_HASH={:016x}", h.finish());
}

fn collect(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).expect("read source dir").flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect(&path, out);
        } else if path.extension().is_some_and(|e| e == "rs") {
            out.push(path);
        }
    }
}

//! Lists resource types, or writes raw resources to disk for offline inspection (shader databases
//! are disassembled by `tools/dxbc_disasm.py`).
//! `cargo run --example shader_dump types [name-substring]`
//! `cargo run --example shader_dump dump <name-substring|type-hex> <out-dir>`
//! `cargo run --example shader_dump ebx <name-substring> [class-substring]` prints EBX instances (`IMPORTS=1` also resolves its imports).
//! `cargo run --example shader_dump tex <texture>...` prints texture headers (`TEX_OUT=<dir>` also writes their pixel chunks).
//! (data path from `CNC_DATA`).

use std::collections::BTreeMap;
use std::io::Cursor;
use std::path::PathBuf;

use binrw::BinRead;

use rts_proto::blueprint::NameIndex;
use rts_proto::ebx::Ebx;
use rts_proto::fb::Archive;
use rts_proto::fbformat::TextureHeader;

fn main() -> anyhow::Result<()> {
    let data = std::env::var_os("CNC_DATA").expect("set CNC_DATA to the game's Data directory");
    let archive = Archive::open(&data)?;
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("types") => {
            let filter = args.get(1).map(String::as_str).unwrap_or("");
            let mut types: BTreeMap<u32, Vec<&str>> = BTreeMap::new();
            for (name, e) in &archive.res {
                if name.contains(filter) {
                    types.entry(e.res_type).or_default().push(name);
                }
            }
            for (t, mut names) in types {
                names.sort();
                println!("{t:08x} {:>6}  {}", names.len(), names.iter().take(4).copied().collect::<Vec<_>>().join("  "));
            }
        }
        Some("dump") => {
            let (filter, out) = (&args[1], PathBuf::from(&args[2]));
            let by_type = u32::from_str_radix(filter, 16).ok().filter(|_| filter.len() == 8);
            for (name, e) in &archive.res {
                if by_type.map_or(!name.contains(filter.as_str()), |t| e.res_type != t) {
                    continue;
                }
                let (_, d) = archive.read_res(name)?;
                let path = out.join(format!("{}.{:08x}", name.replace(['/', '\\'], "__"), e.res_type));
                std::fs::create_dir_all(&out)?;
                std::fs::write(&path, &d)?;
                std::fs::write(path.with_extension("meta"), e.meta)?;
                println!("{name} {:08x} {} bytes", e.res_type, d.len());
            }
        }
        Some("ebx") => {
            let mut names: Vec<&String> = archive.ebx.keys().filter(|n| n.contains(args[1].as_str())).collect();
            names.sort();
            for name in names {
                println!("#### {name}");
                let ebx = Ebx::parse(&archive.read_ebx(name)?)?;
                if std::env::var_os("IMPORTS").is_some() {
                    let index = NameIndex::build(&archive, &[""])?;
                    for (i, (file, _)) in ebx.imports.iter().enumerate() {
                        println!("import {i}: {}", index.get(file).unwrap_or("?"));
                    }
                }
                for i in &ebx.instances {
                    if args.get(2).is_none_or(|t| i.type_name.contains(t.as_str())) {
                        println!("{} {:?}", i.type_name, i.value);
                    }
                }
            }
        }
        Some("tex") => {
            for name in &args[1..] {
                let (_, d) = archive.read_res(name)?;
                let h = TextureHeader::read(&mut Cursor::new(&d))?;
                let chunk = archive.read_chunk(&h.chunk_id)?;
                println!("{name}: {h:?} chunk {} bytes", chunk.len());
                if let Some(dir) = std::env::var_os("TEX_OUT") {
                    std::fs::write(PathBuf::from(dir).join(name.replace('/', "__")), &chunk)?;
                }
            }
        }
        _ => {
            anyhow::bail!("usage: shader_dump types [filter] | dump <filter|type-hex> <out-dir> | ebx <name-filter> [type-filter] | tex <texture>...")
        }
    }
    Ok(())
}

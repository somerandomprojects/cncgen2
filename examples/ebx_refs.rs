//! Lists ebx assets that import the given asset, with the classes of their instances that refer to it.
//! `cargo run --example ebx_refs <asset>` with `CNC_DATA` set.
use rts_proto::ebx::{Ebx, Value};

fn refers(v: &Value, import: usize) -> bool {
    match v {
        Value::Import(i) => *i == import,
        Value::Struct(fields) => fields.iter().any(|(_, f)| refers(f, import)),
        Value::Array(items) => items.iter().any(|f| refers(f, import)),
        _ => false,
    }
}

fn main() -> anyhow::Result<()> {
    let archive = rts_proto::fb::Archive::open(std::path::PathBuf::from(std::env::var_os("CNC_DATA").expect("set CNC_DATA")))?;
    let target = std::env::args().nth(1).expect("asset name");
    let guid = rts_proto::ebx::file_guid(&archive.read_ebx(&target)?)?;
    let mut names: Vec<&String> = archive.ebx.keys().collect();
    names.sort();
    for name in names {
        let Ok(bytes) = archive.read_ebx(name) else { continue };
        if !bytes.windows(16).any(|w| w == guid) {
            continue;
        }
        let Ok(ebx) = Ebx::parse(&bytes) else { continue };
        let Some(import) = ebx.imports.iter().position(|(file, _)| *file == guid) else { continue };
        let mut classes: Vec<&str> = ebx.instances.iter().filter(|i| refers(&i.value, import)).map(|i| i.type_name.as_str()).collect();
        classes.dedup();
        println!("{name}: {}", classes.join(", "));
    }
    Ok(())
}

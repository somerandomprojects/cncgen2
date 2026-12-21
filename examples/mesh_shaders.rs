//! Prints each section's material and shader asset for the given mesh assets (`CNC_DATA` set).
//! `cargo run --example mesh_shaders -- <mesh ebx name>...`

use rts_proto::blueprint::NameIndex;
use rts_proto::ebx::{Ebx, Value};

fn main() -> anyhow::Result<()> {
    let archive = rts_proto::fb::Archive::open(std::path::PathBuf::from(std::env::var_os("CNC_DATA").expect("set CNC_DATA")))?;
    let index = NameIndex::build(&archive, &[""])?;
    for name in std::env::args().skip(1) {
        let ebx = Ebx::parse(&archive.read_ebx(&name)?)?;
        println!("{name}");
        for (i, inst) in ebx.instances.iter().filter(|i| i.type_name == "MeshMaterial").enumerate() {
            let shader = match inst.value.field("Shader").and_then(|s| s.field("Shader")) {
                Some(Value::Import(k)) => ebx.imports.get(*k).and_then(|(f, _)| index.get(f)).unwrap_or("?").to_owned(),
                other => format!("{other:?}"),
            };
            println!("  material {i}: {shader}");
        }
    }
    Ok(())
}

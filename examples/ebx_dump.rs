//! Prints the instances of an ebx asset, optionally only those whose type contains a filter.
//! `cargo run --example ebx_dump <asset> [type-filter]` with `CNC_DATA` set.
//! `EBX_COMPACT=1` folds inherited base classes into one line per instance, drops engine wiring
//! fields (`Flags`, `Transform`, ...) and resolves imports to asset names where it can.
use rts_proto::ebx::{BASE_FIELD, Ebx, TYPE_FIELD, Value};

const WIRING: &[&str] = &["Flags", "IndexInBlueprint", "Components", "Excluded", "Transform", "$type"];

fn compact(ebx: &Ebx, names: &rts_proto::blueprint::NameIndex, v: &Value, out: &mut String) {
    match v {
        Value::Struct(fields) => {
            let ty = v.type_name().unwrap_or("");
            out.push_str(ty);
            out.push('{');
            let mut first = true;
            let mut flat: Vec<(&str, &Value)> = Vec::new();
            fn collect<'a>(v: &'a Value, flat: &mut Vec<(&'a str, &'a Value)>) {
                let Value::Struct(fields) = v else { return };
                for (k, v) in fields {
                    if k == BASE_FIELD {
                        collect(v, flat);
                    } else if k != TYPE_FIELD {
                        flat.push((k, v));
                    }
                }
            }
            collect(v, &mut flat);
            let _ = fields;
            for (k, v) in flat {
                if WIRING.contains(&k) {
                    continue;
                }
                if !first {
                    out.push_str(", ");
                }
                first = false;
                out.push_str(k);
                out.push('=');
                compact(ebx, names, v, out);
            }
            out.push('}');
        }
        Value::Array(items) => {
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                compact(ebx, names, item, out);
            }
            out.push(']');
        }
        Value::Import(i) => {
            let file = ebx.imports.get(*i).map(|(f, _)| f);
            match file.and_then(|f| names.get(f)) {
                Some(name) => out.push_str(&format!("<{name}>")),
                None => out.push_str(&format!("<import {i}>")),
            }
        }
        Value::Instance(i) => match ebx.instance(v) {
            Some(inst) => out.push_str(&format!("#{i}:{}", inst.type_name)),
            None => out.push_str("null"),
        },
        Value::String(Some(s)) => out.push_str(&format!("{s:?}")),
        Value::Enum(n, Some(name)) => out.push_str(&format!("{name}({n})")),
        Value::Int(n) | Value::Enum(n, None) => out.push_str(&n.to_string()),
        Value::Float(f) => out.push_str(&format!("{f}")),
        Value::Bool(b) => out.push_str(&b.to_string()),
        other => out.push_str(&format!("{other:?}")),
    }
}

fn main() -> anyhow::Result<()> {
    let archive = rts_proto::fb::Archive::open(std::path::PathBuf::from(std::env::var_os("CNC_DATA").expect("set CNC_DATA")))?;
    let mut args = std::env::args().skip(1);
    let pattern = args.next().expect("asset name");
    let filter = args.next().unwrap_or_default().to_ascii_lowercase();
    // `prefix*` dumps every asset under the prefix, each line led by the asset name.
    let assets: Vec<String> = match pattern.strip_suffix('*') {
        Some(prefix) => {
            let mut v: Vec<String> = archive.ebx.keys().filter(|n| n.starts_with(prefix)).cloned().collect();
            v.sort();
            v
        }
        None => vec![pattern.clone()],
    };
    let lead = |name: &str| if assets.len() > 1 { format!("{name} ") } else { String::new() };
    let compact_mode = std::env::var_os("EBX_COMPACT").is_some();
    let names = if compact_mode {
        Some(rts_proto::blueprint::NameIndex::build(&archive, &["_rts/", "staticdata/", "levels/", "gameconfigurations/"])?)
    } else {
        None
    };
    for name in &assets {
        let Ok(ebx) = Ebx::parse(&archive.read_ebx(name)?) else { continue };
        for (i, inst) in ebx.instances.iter().enumerate().filter(|(_, i)| i.type_name.to_ascii_lowercase().contains(&filter)) {
            match &names {
                Some(names) => {
                    let mut out = String::new();
                    compact(&ebx, names, &inst.value, &mut out);
                    println!("{}#{} {out}", lead(name), i + 1);
                }
                None => println!("{}{} {:?}", lead(name), inst.type_name, inst.value),
            }
        }
    }
    Ok(())
}

//! Lists ebx and res asset names containing every argument (case-insensitive). `CNC_DATA` must be set.
fn main() -> anyhow::Result<()> {
    let archive = rts_proto::fb::Archive::open(std::path::PathBuf::from(std::env::var_os("CNC_DATA").expect("set CNC_DATA")))?;
    let needles: Vec<String> = std::env::args().skip(1).map(|a| a.to_ascii_lowercase()).collect();
    let matches = |n: &str| needles.iter().all(|w| n.to_ascii_lowercase().contains(w.as_str()));
    let mut names: Vec<String> = archive.ebx.keys().filter(|n| matches(n)).map(|n| format!("ebx {n}")).collect();
    names.extend(archive.res.keys().filter(|n| matches(n)).map(|n| format!("res {n}")));
    names.sort();
    for n in names {
        println!("{n}");
    }
    Ok(())
}

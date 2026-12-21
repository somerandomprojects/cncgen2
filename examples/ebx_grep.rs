//! Lists ebx assets whose raw bytes (type and field name tables included) contain every argument.
//! `CNC_DATA` must be set.
fn main() -> anyhow::Result<()> {
    let archive = rts_proto::fb::Archive::open(std::path::PathBuf::from(std::env::var_os("CNC_DATA").expect("set CNC_DATA")))?;
    let needles: Vec<Vec<u8>> = std::env::args().skip(1).map(|a| a.into_bytes()).collect();
    let mut names: Vec<&String> = archive.ebx.keys().collect();
    names.sort();
    for name in names {
        let Ok(bytes) = archive.read_ebx(name) else { continue };
        if needles.iter().all(|n| bytes.windows(n.len()).any(|w| w == n.as_slice())) {
            println!("{name}");
        }
    }
    Ok(())
}

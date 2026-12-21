//! Writes the Luau definition files generated from the Rust types (`cargo xtask gen-types`);
//! with `--check`, writes nothing and fails if any is out of date.

fn main() -> anyhow::Result<()> {
    let check = std::env::args().any(|a| a == "--check");
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let stale = cnc_script::luau_types::generate(root, check)?;
    for path in &stale {
        println!("{} {}", if check { "stale:" } else { "wrote" }, path.display());
    }
    anyhow::ensure!(!check || stale.is_empty(), "Luau definitions are out of date; run `cargo xtask gen-types`");
    Ok(())
}
